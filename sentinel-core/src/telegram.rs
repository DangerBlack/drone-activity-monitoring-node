//! Telegram Bot API sopra un trasporto HTTP astratto ([`Http`]).
//!
//! Il firmware implementa `Http` con `EspHttpConnection` (TLS mbedtls); i
//! test con un mock. L'URL contiene il token: le implementazioni di `Http`
//! NON devono mai metterlo nei messaggi d'errore, e qui non lo logghiamo.

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// Trasporto HTTP(S) minimo.
pub trait Http {
    /// POST con body JSON. `Err` = errore di trasporto (DNS, TLS, timeout),
    /// senza l'URL nel testo.
    fn post_json(&mut self, url: &str, body: &str) -> Result<HttpResponse, String>;
    /// GET semplice (healthcheck).
    fn get(&mut self, url: &str) -> Result<HttpResponse, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TgError {
    /// Rete/TLS/timeout: si ritenta alla prossima finestra.
    Network(String),
    /// 429: attendere `retry_after` secondi e ritentare.
    RetryAfter(u64),
    /// Errore dell'API (4xx/5xx) con descrizione.
    Api { code: u16, description: String },
}

impl TgError {
    /// Errore che ritentando non si risolve (4xx tranne 429).
    pub fn is_permanent(&self) -> bool {
        matches!(self, TgError::Api { code, .. } if (400..500).contains(code) && *code != 429)
    }
}

impl std::fmt::Display for TgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TgError::Network(e) => write!(f, "rete: {e}"),
            TgError::RetryAfter(s) => write!(f, "429 retry_after={s}s"),
            TgError::Api { code, description } => write!(f, "API {code}: {description}"),
        }
    }
}

/// Una `callback_query` ricevuta (pressione di un bottone inline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callback {
    pub update_id: i64,
    pub query_id: String,
    pub data: String,
    /// Chat e messaggio da cui arriva il bottone.
    pub chat_id: Option<i64>,
    pub message_id: Option<i64>,
}

pub struct Telegram {
    base: String,
    chat: String,
}

impl Telegram {
    pub const API: &'static str = "https://api.telegram.org";

    pub fn new(token: &str, chat: &str) -> Self {
        Self::with_api(Self::API, token, chat)
    }

    pub fn with_api(api: &str, token: &str, chat: &str) -> Self {
        Telegram { base: format!("{api}/bot{token}"), chat: chat.to_string() }
    }

    pub fn chat(&self) -> &str {
        &self.chat
    }

    /// `chat_id` come JSON: numerico se possibile (`-100...` per i gruppi),
    /// stringa per `@canale`.
    fn chat_json(&self) -> Value {
        match self.chat.parse::<i64>() {
            Ok(n) => json!(n),
            Err(_) => json!(self.chat),
        }
    }

    /// Chiama un metodo e ritorna `result`.
    pub fn call(&self, http: &mut dyn Http, method: &str, body: &Value) -> Result<Value, TgError> {
        let url = format!("{}/{method}", self.base);
        let resp = http.post_json(&url, &body.to_string()).map_err(TgError::Network)?;
        let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
        let code = v.get("error_code").and_then(Value::as_u64).map(|c| c as u16).unwrap_or(resp.status);
        if code == 429 {
            let s = v.pointer("/parameters/retry_after").and_then(Value::as_u64).unwrap_or(5);
            return Err(TgError::RetryAfter(s));
        }
        if code == 0 || (resp.status >= 500 && v.is_null()) {
            return Err(TgError::Network(format!("HTTP {}", resp.status)));
        }
        let description = v.get("description").and_then(Value::as_str).unwrap_or("?").to_string();
        Err(TgError::Api { code, description })
    }

    fn message_id(v: &Value) -> Option<i64> {
        v.get("message_id").and_then(Value::as_i64)
    }

    pub fn send_message(
        &self,
        http: &mut dyn Http,
        text: &str,
        markup: Option<&Value>,
    ) -> Result<Option<i64>, TgError> {
        let mut body = json!({
            "chat_id": self.chat_json(),
            "text": text,
            "disable_web_page_preview": true,
        });
        if let Some(m) = markup {
            body["reply_markup"] = m.clone();
        }
        self.call(http, "sendMessage", &body).map(|v| Self::message_id(&v))
    }

    pub fn send_location(
        &self,
        http: &mut dyn Http,
        lat: f64,
        lon: f64,
        markup: Option<&Value>,
    ) -> Result<Option<i64>, TgError> {
        let mut body = json!({ "chat_id": self.chat_json(), "latitude": lat, "longitude": lon });
        if let Some(m) = markup {
            body["reply_markup"] = m.clone();
        }
        self.call(http, "sendLocation", &body).map(|v| Self::message_id(&v))
    }

    /// Short poll (`timeout=0`): la finestra Wi-Fi deve restare breve.
    /// Solo `callback_query`.
    pub fn get_updates(&self, http: &mut dyn Http, offset: i64) -> Result<Vec<Callback>, TgError> {
        let body = json!({ "offset": offset, "timeout": 0, "allowed_updates": ["callback_query"] });
        let v = self.call(http, "getUpdates", &body)?;
        let mut out = Vec::new();
        for u in v.as_array().map(Vec::as_slice).unwrap_or(&[]) {
            let Some(update_id) = u.get("update_id").and_then(Value::as_i64) else { continue };
            let cq = u.get("callback_query");
            out.push(Callback {
                update_id,
                query_id: cq.and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_string(),
                data: cq.and_then(|c| c.get("data")).and_then(Value::as_str).unwrap_or("").to_string(),
                chat_id: cq.and_then(|c| c.pointer("/message/chat/id")).and_then(Value::as_i64),
                message_id: cq.and_then(|c| c.pointer("/message/message_id")).and_then(Value::as_i64),
            });
        }
        Ok(out)
    }

    pub fn answer_callback(&self, http: &mut dyn Http, query_id: &str, text: &str) -> Result<(), TgError> {
        self.call(http, "answerCallbackQuery", &json!({ "callback_query_id": query_id, "text": text })).map(|_| ())
    }

    pub fn edit_reply_markup(
        &self,
        http: &mut dyn Http,
        chat_id: i64,
        message_id: i64,
        markup: &Value,
    ) -> Result<(), TgError> {
        self.call(
            http,
            "editMessageReplyMarkup",
            &json!({ "chat_id": chat_id, "message_id": message_id, "reply_markup": markup }),
        )
        .map(|_| ())
    }

    /// Il callback arriva dalla nostra chat?
    pub fn is_our_chat(&self, chat_id: Option<i64>) -> bool {
        match (chat_id, self.chat.parse::<i64>()) {
            (Some(c), Ok(ours)) => c == ours,
            // chat configurata come @canale: non verificabile per id.
            (Some(_), Err(_)) => true,
            (None, _) => false,
        }
    }
}

/// Inline keyboard con il bottone di snooze per `serial`.
pub fn snooze_keyboard(serial: &str) -> Value {
    json!({ "inline_keyboard": [[{
        "text": "😴 Snooze 3h",
        "callback_data": format!("{}{serial}", crate::snooze::CALLBACK_PREFIX),
    }]]})
}

/// Keyboard di conferma (sostituisce il bottone dopo lo snooze).
pub fn snoozed_keyboard(until: &str) -> Value {
    json!({ "inline_keyboard": [[{ "text": format!("😴 Silenziato fino a {until}"), "callback_data": "noop" }]] })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub struct Canned(pub Vec<HttpResponse>, pub Vec<(String, String)>);
    impl Http for Canned {
        fn post_json(&mut self, url: &str, body: &str) -> Result<HttpResponse, String> {
            self.1.push((url.to_string(), body.to_string()));
            Ok(self.0.remove(0))
        }
        fn get(&mut self, _url: &str) -> Result<HttpResponse, String> {
            unreachable!()
        }
    }

    fn r(status: u16, body: &str) -> HttpResponse {
        HttpResponse { status, body: body.into() }
    }

    #[test]
    fn errors_are_classified() {
        let tg = Telegram::new("TOKEN", "123");
        let mut h = Canned(
            vec![
                r(200, r#"{"ok":true,"result":{"message_id":7}}"#),
                r(429, r#"{"ok":false,"error_code":429,"description":"Too Many","parameters":{"retry_after":12}}"#),
                r(400, r#"{"ok":false,"error_code":400,"description":"chat not found"}"#),
                r(502, "<html>bad gateway</html>"),
            ],
            vec![],
        );
        assert_eq!(tg.send_message(&mut h, "hi", None), Ok(Some(7)));
        assert_eq!(tg.send_message(&mut h, "hi", None), Err(TgError::RetryAfter(12)));
        let e = tg.send_message(&mut h, "hi", None).unwrap_err();
        assert!(e.is_permanent(), "{e}");
        let e = tg.send_message(&mut h, "hi", None).unwrap_err();
        assert!(matches!(e, TgError::Network(_)) && !e.is_permanent());
        assert_eq!(h.1[0].0, "https://api.telegram.org/botTOKEN/sendMessage");
        let body: Value = serde_json::from_str(&h.1[0].1).unwrap();
        assert_eq!(body["chat_id"], json!(123));
    }

    #[test]
    fn parses_callback_updates() {
        let tg = Telegram::new("T", "42");
        let mut h = Canned(
            vec![r(
                200,
                r#"{"ok":true,"result":[{"update_id":900,"callback_query":{"id":"cq1","data":"snooze:SN1",
                    "message":{"message_id":55,"chat":{"id":42}}}},{"update_id":901}]}"#,
            )],
            vec![],
        );
        let cbs = tg.get_updates(&mut h, 0).unwrap();
        assert_eq!(cbs.len(), 2);
        assert_eq!(cbs[0].data, "snooze:SN1");
        assert_eq!((cbs[0].chat_id, cbs[0].message_id), (Some(42), Some(55)));
        assert!(tg.is_our_chat(cbs[0].chat_id));
        assert!(!tg.is_our_chat(Some(43)));
        assert_eq!(cbs[1].data, "");
    }
}
