//! Webhook notification channel: one HTTP(S) POST with a JSON body per
//! APPEAR / DEPART (and per storage alert).
//!
//! Independent from Telegram: no snooze (filtering is up to the receiver,
//! e.g. n8n), its own outbox records, its own failures. The body carries
//! both `text` and `content` with the same human-readable message, so Slack
//! (`text`) and Discord (`content`) incoming webhooks accept it as is.
//! The full format is documented in `docs/WEBHOOK.md`.
//!
//! The URL often contains a secret: it never appears in errors or logs.

use serde_json::{json, Value};

use crate::notify;
use crate::outbox::{NotifyKind, Record};
use crate::telegram::Http;

/// Version of the JSON body; bumped on incompatible changes.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookError {
    /// Transport error (DNS, TLS, timeout): retried at the next window.
    Network(String),
    /// Non-2xx answer.
    Status(u16),
}

impl WebhookError {
    /// Retrying will not help: 4xx except 408 (timeout) and 429 (rate limit).
    pub fn is_permanent(&self) -> bool {
        matches!(self, WebhookError::Status(c) if (400..500).contains(c) && *c != 408 && *c != 429)
    }
}

impl std::fmt::Display for WebhookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WebhookError::Network(e) => write!(f, "network: {e}"),
            WebhookError::Status(c) => write!(f, "HTTP {c}"),
        }
    }
}

fn kind_str(k: NotifyKind) -> &'static str {
    match k {
        NotifyKind::Appear => "APPEAR",
        NotifyKind::Depart => "DEPART",
    }
}

/// JSON body for a drone event.
pub fn event_body(r: &Record) -> Value {
    let text = notify::plain_text(r);
    let p = &r.payload;
    let link = |la: Option<f64>, lo: Option<f64>| match (la, lo) {
        (Some(la), Some(lo)) => Value::String(notify::map_link(la, lo)),
        _ => Value::Null,
    };
    json!({
        "source": "damn",
        "schema": SCHEMA,
        "type": kind_str(r.kind),
        "id": r.id,
        "event_id": r.event_id,
        "text": text,
        "content": text,
        "maps": {
            "drone": link(p.drone_lat, p.drone_lon),
            "pilot": link(p.pilot_lat, p.pilot_lon),
        },
        "payload": p,
    })
}

/// JSON body for a storage alert (`kind`: "boot", "failing", "recovered").
pub fn alert_body(kind: &str, text: &str) -> Value {
    json!({
        "source": "damn",
        "schema": SCHEMA,
        "type": "ALERT",
        "alert": kind,
        "text": text,
        "content": text,
    })
}

/// POSTs `body` to `url`. Success = any 2xx.
pub fn post(http: &mut dyn Http, url: &str, body: &Value) -> Result<(), WebhookError> {
    let resp = http.post_json(url, &body.to_string()).map_err(WebhookError::Network)?;
    if (200..300).contains(&resp.status) {
        Ok(())
    } else {
        Err(WebhookError::Status(resp.status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_classified() {
        assert!(WebhookError::Status(404).is_permanent());
        assert!(!WebhookError::Status(429).is_permanent());
        assert!(!WebhookError::Status(408).is_permanent());
        assert!(!WebhookError::Status(502).is_permanent());
        assert!(!WebhookError::Network("x".into()).is_permanent());
    }
}
