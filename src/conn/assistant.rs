//! Language models that look through the libraries. Porterr works the same without one.

use super::{Assistant, Field, Input, Kind, Open, Settings, Type, field, send};
use anthropic::types::beta::messages::{BetaFallbacksParam, BetaJsonOutputFormat, BetaMessageParam, BetaOutputConfig, BetaStopReason, MessageCreateParams};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const BATCH: Field = field("batch", "Titles in one question", Input::Text);

pub static OPENAI: Type = Type {
    kind: Kind::Assistant,
    id: "openai",
    name: "Your own model server",
    label: "AI",
    about: "Ollama, llama.cpp, LM Studio, Docker Model Runner, or any service with OpenAI’s chat format.",
    media: &[],
    fields: &[field("url", "Address", Input::Url).hint("Such as http://192.168.1.20:11434/v1").needed(), field("model", "Model", Input::Text).hint("Its name on that server. Small ones miss a lot, so take one with 9 billion parameters or more").needed(), field("key", "API key", Input::Secret).hint("Only if the server asks for one"), BATCH.default("40").hint("Fewer when the model has a short memory, more when it is a large one")],
    open: |s, http| {
        let url = s.url("url")?;
        let url = if url.contains("/v1") { url } else { format!("{url}/v1") };
        Ok(Open::Assistant(Arc::new(OpenAi { http: http.clone(), url, model: s.get("model").into(), key: s.get("key").into(), batch: batch(s)? })))
    },
};

pub static CLAUDE: Type = Type {
    kind: Kind::Assistant,
    id: "claude",
    name: "Claude",
    label: "AI",
    about: "Anthropic’s model, over the internet. It is paid for by use.",
    media: &[],
    fields: &[field("key", "API key", Input::Secret).hint("From platform.claude.com").needed(), field("model", "Model", Input::Text).default("claude-opus-5-6").needed(), BATCH.default("150"), field("url", "Address", Input::Url).default("https://api.anthropic.com").hint("Only different when you go through a proxy").needed()],
    open: |s, _| {
        let client = anthropic::Client::builder().api_key(s.get("key")).base_url(s.url("url")?).timeout(LONG).build().context("Claude can’t be set up like this")?;
        Ok(Open::Assistant(Arc::new(Claude { client, model: s.get("model").into(), batch: batch(s)? })))
    },
};

/// A model on a home server thinks for minutes.
const LONG: Duration = Duration::from_secs(900);

fn batch(s: &Settings) -> Result<usize> {
    s.get("batch").parse().ok().filter(|n| (5..=1000).contains(n)).context("“Titles in one question” has to be a number from 5 to 1000.")
}

struct OpenAi {
    http: reqwest::Client,
    url: String,
    model: String,
    key: String,
    batch: usize,
}

#[async_trait]
impl Assistant for OpenAi {
    async fn ask(&self, system: &str, text: &str, schema: &Value) -> Result<String> {
        let plain = json!({ "model": self.model, "messages": [{ "role": "system", "content": system }, { "role": "user", "content": text }] });
        let mut strict = plain.clone();
        strict["temperature"] = json!(0.2);
        strict["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "answer", "strict": true, "schema": schema } });
        let post = |body: &Value| {
            let r = self.http.post(format!("{}/chat/completions", self.url)).timeout(LONG).json(body);
            if self.key.is_empty() { r } else { r.bearer_auth(&self.key) }
        };
        let r = match post(&strict).send().await {
            // Not every server knows schemas, and some models refuse a temperature.
            Ok(r) if matches!(r.status().as_u16(), 400 | 422) => send("The model server", post(&plain)).await?,
            r => super::check("The model server", r).await?,
        };
        let v: Value = r.json().await.context("The model server sent an answer Porterr can’t read")?;
        let first = &v["choices"][0];
        ensure!(first["finish_reason"] != "length", "The model ran out of room in the middle of its answer. Ask about fewer titles at a time, or give it a larger context.");
        first["message"]["content"].as_str().map(str::to_owned).context("The model server sent an answer without text.")
    }
    fn batch(&self) -> usize {
        self.batch
    }
}

struct Claude {
    client: anthropic::Client,
    model: String,
    batch: usize,
}

#[async_trait]
impl Assistant for Claude {
    async fn ask(&self, system: &str, text: &str, schema: &Value) -> Result<String> {
        // When a safety check stops an answer, another model gives it, instead of nobody.
        let params = MessageCreateParams::new(self.model.as_str(), [BetaMessageParam::user(text)], 64_000).system(system).output_config(BetaOutputConfig::new().format(BetaJsonOutputFormat::new(schema.clone()))).add_beta("server-side-fallback-2026-07-01").fallbacks(BetaFallbacksParam::Default);
        let message = async { self.client.beta().messages().create_stream(params).accumulate().await?.final_message().await.map_err(anyhow::Error::from) }.await.map_err(|e| if format!("{e:#}").contains("authentication_error") { anyhow::anyhow!("Claude refused the API key.") } else { e.context("Claude did not answer") })?;
        match &message.stop_reason {
            Some(BetaStopReason::EndTurn) => {}
            Some(BetaStopReason::MaxTokens) => bail!("Claude ran out of room in the middle of its answer. Ask about fewer titles at a time."),
            Some(BetaStopReason::Refusal) => bail!("Claude declined to answer this."),
            _ => bail!("Claude stopped before its answer was complete. Try again."),
        }
        Ok(message.text())
    }
    fn batch(&self) -> usize {
        self.batch
    }
}
