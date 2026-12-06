//! The only network operations in package 2: pairing, discovery and reads.
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use ureq::{
    Agent, Body,
    http::Response,
    tls::{RootCerts, TlsConfig},
};
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop};

#[cfg(test)]
pub(crate) mod edits;

fn bearer(credential: &str) -> Result<ureq::http::HeaderValue> {
    let mut value = ureq::http::HeaderValue::from_str(&format!("Bearer {credential}"))
        .map_err(|_| anyhow!("Stored credential is invalid. No authenticated request was sent."))?;
    value.set_sensitive(true);
    Ok(value)
}

pub fn random<const N: usize>() -> Result<String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("Secure randomness is unavailable."))?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    bytes.zeroize();
    Ok(encoded)
}

pub fn id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn origin(value: &str) -> Result<String> {
    let invalid = || anyhow!("Enter an HTTPS origin without a path, account, query, or fragment.");
    let raw = value.trim().strip_prefix("https://").ok_or_else(invalid)?;
    let authority = raw.strip_suffix('/').unwrap_or(raw);
    ensure!(
        !authority.contains(['@', '?', '#', '/', '\\'])
            && !authority.chars().any(char::is_whitespace),
        invalid()
    );
    let url = Url::parse(value.trim()).map_err(|_| invalid())?;
    ensure!(url.host().is_some() && url.path() == "/", invalid());
    Ok(url.origin().ascii_serialization())
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct Redemption {
    pub code: String,
    pub device_id: String,
    pub request_id: String,
    pub credential_secret: String,
}

impl Redemption {
    pub fn new(code: &str, device: &str) -> Result<Self> {
        let code = code.trim();
        ensure!(
            code.len() == 11
                && code.as_bytes()[5] == b'-'
                && code
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| i == 5 || b.is_ascii_alphanumeric()),
            "Enter the pairing code shown in Nodus Web (XXXXX-XXXXX)."
        );
        Ok(Self {
            code: code.to_ascii_uppercase(),
            device_id: device.into(),
            request_id: random::<16>()?,
            credential_secret: random::<32>()?,
        })
    }
}

#[derive(Deserialize, Serialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    pub credential: String,
    pub token_id: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RetryHold {
    started: Instant,
    duration: Duration,
}

impl RetryHold {
    pub(crate) fn remaining(self) -> Duration {
        self.duration.saturating_sub(self.started.elapsed())
    }
}

impl std::fmt::Display for RetryHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Server asked us to wait before sending another request.")
    }
}

impl std::error::Error for RetryHold {}

pub struct Client {
    agent: Agent,
    retry_hold: Cell<Option<RetryHold>>,
    #[cfg(test)]
    hide_next_patch_success: Cell<bool>,
}

impl Client {
    pub fn new() -> Self {
        Self::with_roots(RootCerts::PlatformVerifier)
    }

    pub(super) fn with_roots(roots: RootCerts) -> Self {
        let config = Agent::config_builder()
            .tls_config(TlsConfig::builder().root_certs(roots).build())
            .max_redirects(0)
            .https_only(true)
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(25)))
            .build();
        Self {
            agent: config.into(),
            retry_hold: Cell::new(None),
            #[cfg(test)]
            hide_next_patch_success: Cell::new(false),
        }
    }

    pub(crate) fn ready(&self) -> Result<()> {
        if let Some(hold) = self
            .retry_hold
            .get()
            .filter(|hold| !hold.remaining().is_zero())
        {
            return Err(hold.into());
        }
        Ok(())
    }

    fn error(&self, mut response: Response<Body>, pairing: bool) -> anyhow::Error {
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        // V2 sends decimal seconds. Fall back to its documented 60 seconds on 429
        // without a usable header. Elapsed time avoids overflowing an Instant.
        if status == 429 {
            let hold = RetryHold {
                started: Instant::now(),
                duration: Duration::from_secs(retry_after.unwrap_or(60).max(1)),
            };
            self.retry_hold.set(Some(hold));
            return hold.into();
        }
        let code = error_code(&mut response);
        if status == 503
            && code.as_deref() != Some("recovery_required")
            && let Some(seconds) = retry_after
        {
            let hold = RetryHold {
                started: Instant::now(),
                duration: Duration::from_secs(seconds.max(1)),
            };
            self.retry_hold.set(Some(hold));
            return hold.into();
        }
        anyhow!(match (status, pairing, code.as_deref()) {
            (503, _, Some("recovery_required")) =>
                "Server is in recovery quarantine. Contact the server owner before refreshing.",
            (401 | 403, false, _) =>
                "Server denied this credential. Cached notes are unchanged; check the device in Nodus Web.",
            (409, true, _) =>
                "Pairing identity conflict. The protected request was retained; contact the server owner.",
            (503, _, _) => "Server temporarily unavailable. Try again later.",
            (300..=399, _, _) =>
                "Server redirected an API request. Check the configured HTTPS origin.",
            (_, true, _) =>
                "Pairing outcome not confirmed. Use Retry pairing to replay the protected request.",
            _ => "Server rejected a mirror read. Cached notes are unchanged by this response.",
        })
    }

    pub fn redeem(&self, origin: &str, request: &Redemption) -> Result<Option<Credential>> {
        self.ready()?;
        let mut response = self
            .agent
            .post(format!("{origin}/auth/pairings/redeem"))
            .send_json(request)
            .map_err(|_| {
                anyhow!(
                    "Pairing outcome not confirmed. Check HTTPS connectivity and use Retry pairing."
                )
            })?;
        if response.status().as_u16() == 401
            && error_code(&mut response).as_deref() == Some("invalid_pairing")
        {
            return Ok(None);
        }
        if response.status().as_u16() != 200 {
            return Err(self.error(response, true));
        }
        let result: Credential = response
            .body_mut()
            .with_config()
            .limit(8192)
            .read_json()
            .map_err(|_| anyhow!("Pairing reply was unreadable. Use Retry pairing."))?;
        ensure!(
            id(&result.token_id)
                && result.credential
                    == format!("{}.{}", result.token_id, request.credential_secret),
            "Pairing reply did not match the protected request. Use Retry pairing or contact the server owner."
        );
        Ok(Some(result))
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        origin: &str,
        path: &str,
        credential: &str,
        bytes: u64,
    ) -> Result<T> {
        self.ready()?;
        let mut response = self
            .agent
            .get(format!("{origin}{path}"))
            .header("authorization", bearer(credential)?)
            .call()
            .map_err(|_| {
                anyhow!("Could not reach the HTTPS server. The cached library is still available.")
            })?;
        if response.status().as_u16() != 200 {
            return Err(self.error(response, false));
        }
        response.body_mut().with_config().limit(bytes).read_json()
            .map_err(|_| anyhow!("Server reply was unreadable or used an unsupported schema. This page was not stored."))
    }

    pub fn capabilities(&self, origin: &str, credential: &str) -> Result<Capabilities> {
        let caps: Capabilities = self.get(origin, "/api/v2/capabilities", credential, 65536)?;
        ensure!(
            caps.contract_version == "2.0"
                && id(&caps.realm_id)
                && caps.limits.feed_page_maximum > 0,
            "Unsupported server contract; refresh paused."
        );
        Ok(caps)
    }

    pub fn changes(
        &self,
        origin: &str,
        credential: &str,
        after: i64,
        until: Option<i64>,
        limit: u32,
    ) -> Result<Page> {
        let mut path = format!("/api/v2/changes?after={after}&limit={limit}");
        if let Some(until) = until {
            path.push_str(&format!("&until={until}"));
        }
        // Small pages and an independent hard response limit, not server-controlled allocation.
        let page: Page = self.get(origin, &path, credential, 12 * 1024 * 1024)?;
        ensure!(
            page.events.len() <= limit as usize,
            "Server exceeded the requested page size. This page was not stored."
        );
        Ok(page)
    }
}

fn error_code(response: &mut Response<Body>) -> Option<String> {
    #[derive(Deserialize)]
    struct Error {
        code: String,
    }
    response
        .body_mut()
        .with_config()
        .limit(8192)
        .read_json::<Error>()
        .ok()
        .map(|v| v.code)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    contract_version: String,
    pub realm_id: String,
    pub limits: Limits,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub feed_page_maximum: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Revision(pub i64);

impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        value
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0 && v.to_string() == value)
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("invalid decimal revision"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub events: Vec<Event>,
    pub cursor: Revision,
    pub until: Revision,
    pub has_more: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub revision: Revision,
    pub resource_type: ResourceType,
    pub resource: Box<RawValue>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum ResourceType {
    Note,
    Tag,
    Notebook,
}

impl ResourceType {
    pub fn key(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Tag => "tag",
            Self::Notebook => "notebook",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub revision: Revision,
    pub kind: Kind,
    pub title: String,
    pub text: String,
    pub items: Vec<Item>,
    pub state: NoteState,
    pub markdown_enabled: bool,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NoteState {
    Live,
    Trash,
    Purged,
}

// Unknown types stay identifiable and have no editor or empty-text projection.
#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Checklist,
    #[serde(other)]
    Unsupported,
}

#[derive(Deserialize)]
pub struct Item {
    pub id: String,
    pub text: String,
    pub checked: bool,
    pub position: i64,
    pub revision: Revision,
    pub deleted: bool,
}

#[derive(Deserialize)]
pub struct Organization {
    pub id: String,
    pub revision: Revision,
    #[serde(rename = "name")]
    pub _name: String,
    #[serde(rename = "deleted")]
    pub _deleted: bool,
}
