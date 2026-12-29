use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

/// HTTP client talking to the private `/api/v1/*` gateway with `X-Request-Id` correlation.
#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    run_id: String,
    http: Client,
}

impl ApiClient {
    pub fn new(base_url: &str, timeout: Duration) -> Result<Self> {
        let http = Client::builder()
            .timeout(timeout)
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            run_id: Uuid::new_v4().to_string(),
            http,
        })
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    pub async fn status(&self, scope: &str, history_limit: usize) -> Result<Value> {
        self.get_json(
            "/api/v1/status",
            &[
                ("scope", scope.to_string()),
                ("history_limit", history_limit.to_string()),
            ],
        )
        .await
    }

    pub async fn play(&self, query: &str, scope: &str, replace_queue: bool) -> Result<Value> {
        self.post_json(
            "/api/v1/play",
            &json!({
                "query": query,
                "scope": scope,
                "replace_queue": replace_queue,
            }),
        )
        .await
    }

    pub async fn queue_add(&self, query: &str, scope: &str) -> Result<Value> {
        self.post_json(
            "/api/v1/queue",
            &json!({
                "query": query,
                "scope": scope,
            }),
        )
        .await
    }

    pub async fn queue_list(&self, scope: &str) -> Result<Value> {
        self.get_json("/api/v1/queue", &[("scope", scope.to_string())])
            .await
    }

    pub async fn queue_clear(&self, scope: &str) -> Result<Value> {
        let url = format!("{}/api/v1/queue", self.base_url);
        let resp = self
            .http
            .delete(&url)
            .query(&[("scope", scope)])
            .header("x-request-id", &self.run_id)
            .send()
            .await
            .with_context(|| format!("DELETE {url} failed - is rj-home-server running?"))?;
        decode_response(resp).await
    }

    pub async fn search(&self, query: &str, limit: usize, resolve_stream: bool) -> Result<Value> {
        self.get_json(
            "/api/v1/search",
            &[
                ("q", query.to_string()),
                ("limit", limit.to_string()),
                ("resolve_stream", resolve_stream.to_string()),
            ],
        )
        .await
    }

    pub async fn audits(&self, limit: usize) -> Result<Value> {
        self.get_json("/api/v1/audits", &[("limit", limit.to_string())])
            .await
    }

    pub async fn seek(
        &self,
        scope: &str,
        delta_secs: Option<i64>,
        position_secs: Option<u64>,
    ) -> Result<Value> {
        self.post_json(
            "/api/v1/seek",
            &json!({
                "scope": scope,
                "delta_secs": delta_secs,
                "position_secs": position_secs,
            }),
        )
        .await
    }

    pub async fn send_whatsapp(
        &self,
        scope: &str,
        video_id: Option<&str>,
        to: Option<&str>,
    ) -> Result<Value> {
        self.post_json(
            "/api/v1/whatsapp/send",
            &json!({
                "scope": scope,
                "video_id": video_id,
                "to": to,
            }),
        )
        .await
    }

    pub async fn playlist_list(&self) -> Result<Value> {
        self.get_json("/api/v1/playlists", &[]).await
    }

    pub async fn playlist_show(&self, name: &str) -> Result<Value> {
        let encoded = urlencoding_segment(name);
        self.get_json(&format!("/api/v1/playlists/{encoded}"), &[])
            .await
    }

    pub async fn playlist_add(&self, name: &str, query: &str) -> Result<Value> {
        let encoded = urlencoding_segment(name);
        self.post_json(
            &format!("/api/v1/playlists/{encoded}/tracks"),
            &json!({ "query": query }),
        )
        .await
    }

    pub async fn playlist_remove(&self, name: &str, video_id: &str) -> Result<Value> {
        let encoded = urlencoding_segment(name);
        let url = format!(
            "{}/api/v1/playlists/{encoded}/tracks/{video_id}",
            self.base_url
        );
        let resp = self
            .http
            .delete(&url)
            .header("x-request-id", &self.run_id)
            .send()
            .await
            .with_context(|| format!("DELETE {url} failed - is rj-home-server running?"))?;
        decode_response(resp).await
    }

    pub async fn playlist_delete(&self, name: &str) -> Result<Value> {
        let encoded = urlencoding_segment(name);
        let url = format!("{}/api/v1/playlists/{encoded}", self.base_url);
        let resp = self
            .http
            .delete(&url)
            .header("x-request-id", &self.run_id)
            .send()
            .await
            .with_context(|| format!("DELETE {url} failed - is rj-home-server running?"))?;
        decode_response(resp).await
    }

    pub async fn playlist_play(
        &self,
        name: &str,
        mode: &str,
        scope: &str,
        replace_queue: bool,
    ) -> Result<Value> {
        let encoded = urlencoding_segment(name);
        self.post_json(
            &format!("/api/v1/playlists/{encoded}/play"),
            &json!({
                "mode": mode,
                "scope": scope,
                "replace_queue": replace_queue,
            }),
        )
        .await
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .query(query)
            .header("x-request-id", &self.run_id)
            .send()
            .await
            .with_context(|| format!("GET {url} failed - is rj-home-server running?"))?;
        decode_response(resp).await
    }

    async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("x-request-id", &self.run_id)
            .json(body)
            .send()
            .await
            .with_context(|| format!("POST {url} failed - is rj-home-server running?"))?;
        decode_response(resp).await
    }
}

async fn decode_response<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    let status = resp.status();
    let text = resp.text().await.context("failed to read response body")?;
    if !status.is_success() {
        if let Ok(problem) = serde_json::from_str::<Value>(&text) {
            if let Some(detail) = problem.get("detail").and_then(Value::as_str) {
                bail!("HTTP {status}: {detail}");
            }
        }
        bail!("HTTP {status}: {text}");
    }
    serde_json::from_str(&text).context("failed to decode server JSON response")
}

fn urlencoding_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}
