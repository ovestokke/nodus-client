//! Candidate mutation transport: linked only into the test binary.
use super::*;

pub(crate) const MAX_PATCH: usize = 1024 * 1024;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Patch {
    pub device_id: String,
    pub request_id: String,
    pub expected_revision: String,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<String>,
}

fn present_string<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    String::deserialize(de).map(Some)
}

pub(crate) enum Outcome {
    Saved(Revision),
    Conflict { id: String, revision: Revision },
}

pub(crate) enum Attempt {
    Receipt { status: u16, raw: Vec<u8> },
    Uncertain,
    Blocked(Block),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BlockCode {
    IdempotencyKeyReuse,
    TerminalConflict,
    Rejected,
    RequestTooLarge,
    UnreadableReply,
    Redirect,
    UnsupportedStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Block {
    pub status: u16,
    pub code: BlockCode,
}

pub(crate) fn invalid_receipt(status: u16, raw: &[u8]) -> Block {
    #[derive(Deserialize)]
    struct ErrorCode<'a> {
        code: &'a str,
    }
    let code = match (
        status,
        serde_json::from_slice::<ErrorCode>(raw)
            .ok()
            .map(|v| v.code),
    ) {
        (409, Some("idempotency_key_reuse")) => BlockCode::IdempotencyKeyReuse,
        (409, Some("terminal_conflict")) => BlockCode::TerminalConflict,
        _ => BlockCode::UnreadableReply,
    };
    Block { status, code }
}

pub(crate) fn rejected_status(status: u16) -> Block {
    let code = match status {
        300..=399 => BlockCode::Redirect,
        413 => BlockCode::RequestTooLarge,
        400..=499 => BlockCode::Rejected,
        _ => BlockCode::UnsupportedStatus,
    };
    Block { status, code }
}

pub(crate) fn validate_receipt(status: u16, raw: &[u8], note: &str, base: i64) -> Result<Outcome> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Saved {
        resource_type: String,
        resource_id: String,
        revision: Revision,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Conflict {
        #[serde(rename = "error")]
        _error: String,
        code: String,
        conflict_id: String,
        revision: Revision,
    }
    // A receipt does not echo request IDs: associate it with the authenticated HTTP
    // exchange for the frozen request, and never with a matching feed snapshot.
    let invalid = || anyhow!("Save receipt failed integrity checks; the request was retained.");
    if status == 200 {
        let v: Saved = serde_json::from_slice(raw).map_err(|_| invalid())?;
        ensure!(
            v.resource_type == "note" && v.resource_id == note && v.revision.0 > base,
            invalid()
        );
        Ok(Outcome::Saved(v.revision))
    } else if status == 409 {
        let v: Conflict = serde_json::from_slice(raw).map_err(|_| invalid())?;
        ensure!(
            v.code == "durable_conflict" && id(&v.conflict_id) && v.revision.0 > base,
            invalid()
        );
        Ok(Outcome::Conflict {
            id: v.conflict_id,
            revision: v.revision,
        })
    } else {
        Err(invalid())
    }
}

impl Client {
    pub(crate) fn hide_next_patch_success(&self) {
        self.hide_next_patch_success.set(true);
    }

    pub(crate) fn send_patch(
        &self,
        origin: &str,
        credential: &str,
        path: &str,
        body: &[u8],
    ) -> Result<Attempt> {
        self.send_edit(ureq::http::Method::PATCH, origin, credential, path, body)
    }

    pub(crate) fn send_edit(
        &self,
        method: ureq::http::Method,
        origin: &str,
        credential: &str,
        path: &str,
        body: &[u8],
    ) -> Result<Attempt> {
        self.ready()?;
        let url = format!("{origin}{path}");
        let request = if method == ureq::http::Method::POST {
            self.agent.post(url)
        } else {
            self.agent.patch(url)
        };
        let sent = request
            .header("authorization", bearer(credential)?)
            .content_type("application/json")
            .send(body);
        let Ok(mut response) = sent else {
            return Ok(Attempt::Uncertain);
        };
        let status = response.status().as_u16();
        match status {
            200 | 409 => {
                // Read one byte beyond the receipt bound so an oversized schema cannot
                // be mistaken for a dropped response and automatically attempted again.
                let raw = response.body_mut().with_config().limit(8193).read_to_vec();
                match raw {
                    Ok(raw) if raw.len() <= 8192 => {
                        // Boundary injection: the real response was fully read, but no
                        // receipt reaches the journal. A rejected response cannot consume it.
                        if status == 200 && self.hide_next_patch_success.replace(false) {
                            Ok(Attempt::Uncertain)
                        } else {
                            Ok(Attempt::Receipt { status, raw })
                        }
                    }
                    Ok(_) | Err(ureq::Error::BodyExceedsLimit(_)) => Ok(Attempt::Blocked(Block {
                        status,
                        code: BlockCode::UnreadableReply,
                    })),
                    Err(_) => Ok(Attempt::Uncertain),
                }
            }
            // This also handles the contract's Retry-After (delta seconds); a caller
            // never loops on this step. Auth and recovery failures pause the worker.
            401 | 403 | 429 | 500..=599 => Err(self.error(response, false)),
            _ => Ok(Attempt::Blocked(rejected_status(status))),
        }
    }

    pub(crate) fn evidence(
        &self,
        origin: &str,
        credential: &str,
        conflict_id: &str,
    ) -> Result<Box<RawValue>> {
        ensure!(id(conflict_id), "Invalid conflict identifier.");
        self.get(
            origin,
            &format!("/api/v2/conflicts/{conflict_id}"),
            credential,
            16 * 1024 * 1024,
        )
    }

    pub(crate) fn current_note(
        &self,
        origin: &str,
        credential: &str,
        note_id: &str,
    ) -> Result<Box<RawValue>> {
        ensure!(id(note_id), "Invalid note identifier.");
        self.get(
            origin,
            &format!("/api/v2/notes/{note_id}"),
            credential,
            4 * 1024 * 1024,
        )
    }
}
