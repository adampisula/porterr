use super::{Event, Field, Input, Kind, Message, Notifier, Open, Settings, Type, field, send};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;

const ASK: Field = field("on_ask", "When something needs you", Input::Toggle).default("true");
const FAILED: Field = field("on_failed", "When something fails", Input::Toggle).default("true");
const DELIVERED: Field = field("on_delivered", "When something is delivered", Input::Toggle);

pub static NTFY: Type = Type {
    kind: Kind::Notifier,
    id: "ntfy",
    name: "ntfy",
    label: "NTFY",
    about: "Messages on your phone.",
    media: &[],
    fields: &[field("url", "Address", Input::Url).default("https://ntfy.sh").needed(), field("topic", "Topic", Input::Text).default("porterr").needed(), field("key", "Token", Input::Secret).hint("Only when the topic is protected"), ASK, FAILED, DELIVERED],
    open: |s, http| Ok(Open::Notifier(Arc::new(Ntfy { http: http.clone(), url: s.url("url")?, topic: s.get("topic").into(), key: s.get("key").into(), events: Events::new(s) }))),
};
pub static WEBHOOK: Type = Type {
    kind: Kind::Notifier,
    id: "webhook",
    name: "Webhook",
    label: "HOOK",
    about: "Sends JSON to an address of your choice.",
    media: &[],
    fields: &[field("url", "Address", Input::Secret).hint("Kept secret, since it often has a key in it").needed(), ASK, FAILED, DELIVERED],
    open: |s, http| Ok(Open::Notifier(Arc::new(Webhook { http: http.clone(), url: s.get("url").into(), events: Events::new(s) }))),
};

struct Events([bool; 3]);
impl Events {
    fn new(s: &Settings) -> Self {
        Events([Event::Ask, Event::Failed, Event::Delivered].map(|e| s.on(e.key())))
    }
}

struct Ntfy {
    http: reqwest::Client,
    url: String,
    topic: String,
    key: String,
    events: Events,
}
struct Webhook {
    http: reqwest::Client,
    url: String,
    events: Events,
}

#[async_trait]
impl Notifier for Ntfy {
    async fn send(&self, m: &Message) -> Result<()> {
        let mut body = json!({ "topic": self.topic, "title": m.title, "message": m.text });
        if let Some(link) = &m.link {
            body["click"] = json!(link);
        }
        if m.event == Event::Failed {
            body["priority"] = json!(4);
        }
        let mut r = self.http.post(&self.url).json(&body);
        if !self.key.is_empty() {
            r = r.bearer_auth(&self.key);
        }
        send("ntfy", r).await.map(|_| ())
    }
    fn wants(&self, e: Event) -> bool {
        self.events.0[e as usize]
    }
}

#[async_trait]
impl Notifier for Webhook {
    async fn send(&self, m: &Message) -> Result<()> {
        let event = m.event.key().trim_start_matches("on_");
        send("The webhook", self.http.post(&self.url).json(&json!({ "event": event, "title": m.title, "text": m.text, "link": m.link, "item": m.item }))).await.map(|_| ())
    }
    fn wants(&self, e: Event) -> bool {
        self.events.0[e as usize]
    }
}
