//! The AI providers, reached over their HTTP APIs with the user's own key
//! (REQUIREMENTS.md AI-7): Anthropic's Messages API, OpenAI's Chat
//! Completions, Google's Gemini API, and OpenRouter, which speaks OpenAI's
//! and offers many providers' models behind one key. Any but OpenRouter can be
//! pointed at an endpoint of the user's own, a company's gateway say, and
//! Custom is an OpenAI-compatible server such as Ollama. Each call turns a
//! conversation into one reply; nothing streams yet, so the panel shows a
//! spinner meanwhile.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Who answers. Each keeps its own key and its own chosen model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "google")]
    Google,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "zai")]
    Zai,
    #[serde(rename = "openrouter")]
    OpenRouter,
    /// An OpenAI-compatible server of the user's own: Ollama, LM Studio, vLLM.
    #[serde(rename = "custom")]
    Custom,
}

impl Provider {
    /// In the provider list's order: Custom, then the rest alphabetically.
    pub const ALL: [Provider; 7] = [
        Provider::Custom,
        Provider::Anthropic,
        Provider::DeepSeek,
        Provider::Google,
        Provider::OpenAi,
        Provider::OpenRouter,
        Provider::Zai,
    ];

    /// For the provider list: "Anthropic (Claude)".
    pub fn label(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic (Claude)",
            Provider::OpenAi => "OpenAI",
            Provider::Google => "Google (Gemini)",
            Provider::DeepSeek => "DeepSeek",
            Provider::Zai => "Z.ai (GLM)",
            Provider::OpenRouter => "OpenRouter (many models)",
            Provider::Custom => "Custom (OpenAI-compatible)",
        }
    }

    /// For sentences: "DeepSeek lists its models once the key works".
    pub fn name(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
            Provider::Google => "Google",
            Provider::DeepSeek => "DeepSeek",
            Provider::Zai => "Z.ai",
            Provider::OpenRouter => "OpenRouter",
            Provider::Custom => "The endpoint",
        }
    }

    /// What its keys start with, for the key field's hint.
    pub fn key_hint(self) -> &'static str {
        match self {
            Provider::Anthropic => "sk-ant-…",
            Provider::OpenAi => "sk-…",
            Provider::Google => "AIza…",
            Provider::DeepSeek => "sk-…",
            Provider::Zai => "Paste your Z.ai key",
            Provider::OpenRouter => "sk-or-…",
            Provider::Custom => "Only if it needs one",
        }
    }

    /// Whether it can be pointed at an endpoint of the user's own. OpenRouter
    /// is a routing service itself.
    pub fn takes_endpoint(self) -> bool {
        self != Provider::OpenRouter
    }

    /// Where its API is, shown greyed in the Endpoint box; for Custom, which
    /// has no address of its own, an example.
    pub fn address(self) -> &'static str {
        match self {
            Provider::Anthropic => "https://api.anthropic.com",
            Provider::OpenAi => "https://api.openai.com",
            Provider::Google => "https://generativelanguage.googleapis.com",
            Provider::DeepSeek => "https://api.deepseek.com",
            // Z.ai's address outside China; bigmodel.cn and Coding Plan keys need
            // their own, as a custom endpoint.
            Provider::Zai => "https://api.z.ai/api/paas/v4",
            Provider::OpenRouter => "https://openrouter.ai/api",
            Provider::Custom => "http://localhost:11434/v1",
        }
    }
}

/// What an address typed for a custom endpoint comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    /// Nothing typed, so the provider's own is used.
    Empty,
    Fine,
    /// Usable, but plain http to another machine.
    NotEncrypted,
    /// Not used and not saved, and why.
    Refused(&'static str),
}

impl Address {
    pub fn of(text: &str) -> Self {
        const START: &str = "Start the address with https:// or http://.";
        let text = text.trim();
        if text.is_empty() {
            return Address::Empty;
        }
        let web = |text: &str| {
            let text = text.to_ascii_lowercase();
            text.starts_with("https://") || text.starts_with("http://")
        };
        if !web(text) {
            return Address::Refused(START);
        }
        let Some(url) = reqwest::Url::parse(text).ok().filter(|url| url.host_str().is_some()) else {
            return Address::Refused("That isn't a web address.");
        };
        // Settings are saved as plain text, so nothing secret goes in them.
        if !url.username().is_empty() || url.password().is_some() {
            return Address::Refused(
                "Take the password out of the address: it would be saved as plain text, so this address \
                 isn't used. A key goes in the API key box.",
            );
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Address::Refused(
                "Take out the part after the ? or #: it would be saved as plain text, so this address \
                 isn't used.",
            );
        }
        let host = url.host_str().unwrap_or_default();
        let here = host.eq_ignore_ascii_case("localhost")
            || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if url.scheme() == "http" && !here { Address::NotEncrypted } else { Address::Fine }
    }

    pub fn usable(self) -> bool {
        matches!(self, Address::Fine | Address::NotEncrypted)
    }
}

/// An OpenAI-style address with its version: as given when it has one in it
/// ("/v1", "/api/paas/v4", "/v1beta/openai"), otherwise with "/v1".
fn versioned(address: &str) -> String {
    let path = address.split_once("://").map_or(address, |(_, rest)| rest);
    let is_version = |part: &str| {
        part.strip_prefix('v').is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_ascii_digit()) && rest.chars().all(|c| c.is_ascii_alphanumeric())
        })
    };
    if path.split('/').skip(1).any(is_version) { address.into() } else { format!("{address}/v1") }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// What the API calls it: "claude-opus-5-5".
    pub id: String,
    /// What people call it: "Claude Opus 5.5".
    pub name: String,
    /// Its price, as OpenRouter lists it; the other providers' APIs don't say.
    pub price: Option<String>,
}

/// The Claude models offered before a key is checked, default first. Other
/// providers' models are only known once their API lists them.
pub fn known(provider: Provider) -> Vec<Model> {
    let model = |id: &str, name: &str| Model { id: id.into(), name: name.into(), price: None };
    match provider {
        Provider::Anthropic => vec![
            model("claude-opus-5-5", "Claude Opus 5.5"),
            model("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            model("claude-haiku-5-5", "Claude Haiku 5.5"),
        ],
        Provider::OpenAi
        | Provider::Google
        | Provider::DeepSeek
        | Provider::Zai
        | Provider::OpenRouter
        | Provider::Custom => Vec::new(),
    }
}

/// The model a provider starts with, when it has one before listing.
pub fn default_model(provider: Provider) -> Option<String> {
    known(provider).into_iter().next().map(|m| m.id)
}

/// OpenRouter's name for Claude Opus 5.5, OttoSQL's default model.
const OPENROUTER_DEFAULT: &str = "anthropic/claude-opus-5.5";

/// The model to start with once a provider's list is in: its default, or on
/// OpenRouter Claude Opus 5.5 when listed, or else the newest listed.
pub fn preferred(provider: Provider, listed: &[Model]) -> Option<String> {
    let has = |id: &str| listed.iter().any(|m| m.id == id);
    default_model(provider)
        .filter(|id| has(id))
        .or_else(|| {
            (provider == Provider::OpenRouter && has(OPENROUTER_DEFAULT)).then(|| OPENROUTER_DEFAULT.into())
        })
        .or_else(|| listed.first().map(|m| m.id.clone()))
}

/// One turn of a conversation, as sent back with the next question.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub from_user: bool,
    pub text: String,
    /// Claude's reply as it came, thinking included, which must go back
    /// unchanged; `None` for user turns and other providers' replies.
    pub raw: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    /// For [`Turn::raw`].
    pub raw: Option<Value>,
    /// The reply stopped at its length limit.
    pub cut: bool,
}

/// Where the APIs are, and the HTTP client that reaches them.
#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    anthropic: String,
    openai: String,
    google: String,
    deepseek: String,
    zai: String,
    openrouter: String,
    custom: String,
    /// The address of the user's own endpoint, when this goes through one.
    endpoint: Option<String>,
}

impl Default for Api {
    fn default() -> Self {
        Self {
            anthropic: Provider::Anthropic.address().into(),
            openai: versioned(Provider::OpenAi.address()),
            google: Provider::Google.address().into(),
            deepseek: Provider::DeepSeek.address().into(),
            zai: Provider::Zai.address().into(),
            openrouter: Provider::OpenRouter.address().into(),
            // Only ever an address the user gave.
            custom: String::new(),
            ..Self::at("")
        }
    }
}

/// Room for the answer and, on models that think first, the thinking.
const MAX_TOKENS: u32 = 16_000;
/// Anthropic's API version, sent with each request.
const ANTHROPIC_VERSION: &str = "2026-10-21";
const ATTEMPTS: usize = 3;

impl Api {
    /// Every provider's API at one address: for tests, a local server.
    pub fn at(base: &str) -> Self {
        // TLS through ring, the provider the database drivers already use;
        // it may be installed already, which is just as good.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent(concat!("OttoSQL/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            // Models that think can take a while on a hard question.
            .timeout(Duration::from_secs(300))
            // Not onward to another address, where the key would follow: not
            // every header holding one is dropped on the way.
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let here = attempt.previous().last().is_some_and(|from| {
                    let place = |url: &reqwest::Url| {
                        (
                            url.scheme().to_owned(),
                            url.host_str().map(str::to_owned),
                            url.port_or_known_default(),
                        )
                    };
                    place(from) == place(attempt.url())
                });
                if here && attempt.previous().len() < 10 { attempt.follow() } else { attempt.stop() }
            }))
            .build()
            .expect("the HTTP client builds");
        Self {
            http,
            anthropic: base.into(),
            openai: format!("{base}/v1"),
            google: base.into(),
            deepseek: base.into(),
            zai: base.into(),
            openrouter: base.into(),
            custom: format!("{base}/v1"),
            endpoint: None,
        }
    }

    /// The same, asking an endpoint of the user's own for this provider, if
    /// it has one. Its address can end in the API's version or not.
    pub fn through(&self, provider: Provider, endpoint: Option<&str>) -> Self {
        let mut api = self.clone();
        let Some(address) = endpoint.filter(|_| provider.takes_endpoint()) else { return api };
        let address = address.trim().trim_end_matches('/');
        match provider {
            Provider::Anthropic => api.anthropic = address.strip_suffix("/v1").unwrap_or(address).into(),
            Provider::OpenAi => api.openai = versioned(address),
            Provider::Custom => api.custom = versioned(address),
            Provider::Google => api.google = address.strip_suffix("/v1beta").unwrap_or(address).into(),
            Provider::DeepSeek => api.deepseek = address.into(),
            Provider::Zai => api.zai = address.into(),
            Provider::OpenRouter => {}
        }
        api.endpoint = Some(address.into());
        api
    }

    /// Asking an endpoint of the user's own: it may need no key, and may list
    /// any models, or none.
    fn own(&self, provider: Provider) -> bool {
        self.endpoint.is_some() || provider == Provider::Custom
    }

    /// Who's answering, for sentences.
    fn who(&self, provider: Provider) -> &'static str {
        if self.endpoint.is_some() { Provider::Custom.name() } else { provider.name() }
    }

    /// Where OpenAI's API, or the same at a server of the user's own, is.
    fn openai_style(&self, provider: Provider) -> &str {
        if provider == Provider::Custom { &self.custom } else { &self.openai }
    }

    /// Asks for a list of models. An endpoint of the user's own may have no
    /// such list, which isn't a failure: `Null`, and its model's name gets typed.
    async fn listing(
        &self,
        provider: Provider,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<Value, String> {
        match self.try_send(provider, request).await {
            Err((Some(404 | 405 | 501), _)) if self.own(provider) => Ok(Value::Null),
            other => other.map_err(|(_, message)| message),
        }
    }

    /// The models a key may use, newest first; for Anthropic, the known
    /// ones come first. Also checks the key. An endpoint of the user's own
    /// lists all it has, in its own order, and possibly nothing at all.
    pub async fn models(&self, provider: Provider, key: &str) -> Result<Vec<Model>, String> {
        let key = key.trim();
        let own = self.own(provider);
        if provider == Provider::Custom && self.custom.is_empty() {
            return Err("Type the endpoint's address first.".into());
        }
        if key.is_empty() && !own {
            return Err("Paste a key first.".into());
        }
        let listed = match provider {
            Provider::Anthropic => {
                let url = format!("{}/v1/models?limit=1000", self.anthropic);
                let body = self.listing(provider, || self.anthropic_get(&url, key)).await?;
                let mut models = if own { Vec::new() } else { known(provider) };
                for m in body["data"].as_array().into_iter().flatten() {
                    let id = m["id"].as_str().unwrap_or_default();
                    if !id.is_empty() && !models.iter().any(|k| k.id == id) {
                        let name = m["display_name"].as_str().unwrap_or(id);
                        models.push(Model { id: id.into(), name: name.into(), price: None });
                    }
                }
                models
            }
            Provider::OpenAi | Provider::Custom => {
                let url = format!("{}/models", self.openai_style(provider));
                let body = self.listing(provider, || bearer(self.http.get(&url), key)).await?;
                if own {
                    let ids = body["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str());
                    return Ok(ids.map(|id| Model { id: id.into(), name: id.into(), price: None }).collect());
                }
                let mut models: Vec<(i64, String)> = body["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| Some((m["created"].as_i64().unwrap_or(0), m["id"].as_str()?.to_owned())))
                    .filter(|(_, id)| openai_chat_model(id))
                    .collect();
                models.sort_by(|a, b| b.cmp(a));
                models.into_iter().map(|(_, id)| Model { name: id.clone(), id, price: None }).collect()
            }
            Provider::Google => {
                let url = format!("{}/v1beta/models?pageSize=1000", self.google);
                let body =
                    self.listing(provider, || with_key(self.http.get(&url), "x-goog-api-key", key)).await?;
                let mut models: Vec<Model> = body["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| {
                        m["supportedGenerationMethods"]
                            .as_array()
                            .map_or(own, |methods| methods.iter().any(|x| x == "generateContent"))
                    })
                    .filter_map(|m| {
                        let id = m["name"].as_str()?;
                        let id = id.strip_prefix("models/").or(own.then_some(id))?.to_owned();
                        let name = m["displayName"].as_str().unwrap_or(&id).to_owned();
                        (own || gemini_chat_model(&id)).then_some(Model { id, name, price: None })
                    })
                    .collect();
                if !own {
                    models.sort_by(|a, b| b.id.cmp(&a.id));
                }
                models
            }
            Provider::DeepSeek => {
                let url = format!("{}/models", self.deepseek);
                let body = self.listing(provider, || bearer(self.http.get(&url), key)).await?;
                let mut models: Vec<Model> = body["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| {
                        m["output_modalities"].as_array().is_none_or(|o| o.iter().any(|x| x == "text"))
                    })
                    .filter_map(|m| {
                        let id = m["id"].as_str()?.to_owned();
                        let name = m["name"].as_str().unwrap_or(&id).to_owned();
                        Some(Model { id, name, price: None })
                    })
                    .collect();
                // Its strongest first, so that's the one it starts on.
                models.sort_by_key(|m| !m.id.contains("pro"));
                models
            }
            Provider::Zai => {
                let url = format!("{}/models", self.zai);
                match self.try_send(provider, || bearer(self.http.get(&url), key)).await {
                    Ok(body) => {
                        let mut ids: Vec<String> = body["data"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|m| m["id"].as_str())
                            .filter(|id| own || glm_chat_model(id))
                            .map(str::to_owned)
                            .collect();
                        ids.sort_by(|a, b| {
                            glm_version(b).cmp(&glm_version(a)).then(a.len().cmp(&b.len())).then(a.cmp(b))
                        });
                        ids.into_iter().map(|id| Model { name: id.clone(), id, price: None }).collect()
                    }
                    // Z.ai checks the key before it looks at the address, so the key
                    // is good and only the list is missing.
                    Err((Some(404), _)) => GLM_MODELS
                        .iter()
                        .map(|id| Model { id: (*id).into(), name: (*id).into(), price: None })
                        .collect(),
                    Err((_, message)) => return Err(message),
                }
            }
            Provider::OpenRouter => {
                // Its model list is open to all; the key is checked on its own.
                let key_url = format!("{}/v1/key", self.openrouter);
                self.send(provider, || self.http.get(&key_url).bearer_auth(key)).await?;
                let url = format!("{}/v1/models", self.openrouter);
                let body = self.send(provider, || self.http.get(&url).bearer_auth(key)).await?;
                // Newest first, as listed; batch-only variants left out.
                body["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| writes_text(m))
                    .filter_map(|m| {
                        let id = m["id"].as_str().filter(|id| !id.ends_with(":batch"))?.to_owned();
                        let name = m["name"].as_str().unwrap_or(&id).to_owned();
                        Some(Model { id, name, price: per_million(&m["pricing"]) })
                    })
                    .collect()
            }
        };
        if listed.is_empty() && !own {
            return Err(format!(
                "The key works, but {} lists no models it can use for chat.",
                provider.name()
            ));
        }
        Ok(listed)
    }

    /// Sends the conversation and returns the reply.
    pub async fn complete(
        &self,
        provider: Provider,
        key: &str,
        model: &str,
        system: &str,
        turns: &[Turn],
    ) -> Result<Reply, String> {
        let key = key.trim();
        match provider {
            Provider::Anthropic => {
                let messages: Vec<Value> = turns
                    .iter()
                    .map(|t| match (&t.raw, t.from_user) {
                        (_, true) => json!({"role": "user", "content": t.text}),
                        (Some(raw), false) => json!({"role": "assistant", "content": raw}),
                        (None, false) => json!({"role": "assistant", "content": t.text}),
                    })
                    .collect();
                // The system prompt holds the schema, the same each turn: cache it.
                let body = json!({
                    "model": model,
                    "max_tokens": MAX_TOKENS,
                    "system": [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}],
                    "messages": messages,
                });
                let url = format!("{}/v1/messages", self.anthropic);
                let reply = self.send(provider, || self.anthropic_post(&url, key).json(&body)).await?;
                if reply["stop_reason"] == "refusal" {
                    return Err("Claude declined to answer that. Try asking another way.".into());
                }
                let text: String = reply["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                Ok(Reply {
                    text,
                    raw: Some(reply["content"].clone()),
                    cut: reply["stop_reason"] == "max_tokens",
                })
            }
            Provider::OpenAi | Provider::Custom => {
                let url = format!("{}/chat/completions", self.openai_style(provider));
                self.chat(provider, || bearer(self.http.post(&url), key), model, system, turns).await
            }
            Provider::DeepSeek => {
                let url = format!("{}/chat/completions", self.deepseek);
                self.chat(provider, || bearer(self.http.post(&url), key), model, system, turns).await
            }
            Provider::Zai => {
                let url = format!("{}/chat/completions", self.zai);
                self.chat(provider, || bearer(self.http.post(&url), key), model, system, turns).await
            }
            Provider::OpenRouter => {
                let url = format!("{}/v1/chat/completions", self.openrouter);
                // Names OttoSQL in OpenRouter's activity list, which it asks apps to do.
                let post = || self.http.post(&url).bearer_auth(key).header("X-OpenRouter-Title", "OttoSQL");
                self.chat(provider, post, model, system, turns).await
            }
            Provider::Google => {
                let contents: Vec<Value> = turns
                    .iter()
                    .map(|t| json!({"role": if t.from_user { "user" } else { "model" }, "parts": [{"text": t.text}]}))
                    .collect();
                let body = json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": contents,
                });
                let url = format!("{}/v1beta/models/{model}:generateContent", self.google);
                let reply = self
                    .send(provider, || with_key(self.http.post(&url), "x-goog-api-key", key).json(&body))
                    .await?;
                if let Some(reason) = reply["promptFeedback"]["blockReason"].as_str() {
                    return Err(format!("Gemini blocked the question ({reason}). Try asking another way."));
                }
                let candidate = &reply["candidates"][0];
                let finish = candidate["finishReason"].as_str().unwrap_or_default();
                if matches!(finish, "SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") {
                    return Err(format!("Gemini stopped the answer ({finish}). Try asking another way."));
                }
                let text: String = candidate["content"]["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["thought"] != true)
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                Ok(Reply { text, raw: None, cut: finish == "MAX_TOKENS" })
            }
        }
    }

    /// A conversation in OpenAI's Chat Completions shape, which OpenRouter,
    /// DeepSeek and Z.ai speak too. `post` is the request without its body. What
    /// models that think wrote first comes back apart from the answer, and only
    /// the answer goes back with the next question.
    async fn chat(
        &self,
        provider: Provider,
        post: impl Fn() -> reqwest::RequestBuilder,
        model: &str,
        system: &str,
        turns: &[Turn],
    ) -> Result<Reply, String> {
        let mut messages = vec![json!({"role": "system", "content": system})];
        messages.extend(
            turns
                .iter()
                .map(|t| json!({"role": if t.from_user { "user" } else { "assistant" }, "content": t.text})),
        );
        let body = json!({"model": model, "messages": messages});
        let reply = self.send(provider, || post().json(&body)).await?;
        // OpenRouter can pass on a model's failure inside a 200.
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(format!("{} returned an error: {message}", self.who(provider)));
        }
        let choice = &reply["choices"][0];
        if let Some(refusal) = choice["message"]["refusal"].as_str() {
            return Err(format!("The model declined to answer: {refusal}"));
        }
        match choice["finish_reason"].as_str() {
            // Z.ai calls it "sensitive".
            Some("content_filter" | "sensitive") => {
                return Err(format!(
                    "{}'s content filter stopped the answer. Try asking another way.",
                    self.who(provider)
                ));
            }
            Some("error" | "network_error" | "aborted") => {
                let why = choice["error"]["message"].as_str().unwrap_or("the model's provider failed");
                return Err(format!("{} returned an error: {why}", self.who(provider)));
            }
            Some("insufficient_system_resource") => {
                return Err(format!(
                    "{} is overloaded right now. Try again in a moment.",
                    self.who(provider)
                ));
            }
            Some("model_context_window_exceeded") => {
                return Err("That's too long for this model. Start a new chat, or pick a larger model in \
                            Settings → AI."
                    .to_owned());
            }
            _ => {}
        }
        let text = choice["message"]["content"].as_str().unwrap_or_default().to_owned();
        Ok(Reply { text, raw: None, cut: choice["finish_reason"] == "length" })
    }

    fn anthropic_get(&self, url: &str, key: &str) -> reqwest::RequestBuilder {
        with_key(self.http.get(url), "x-api-key", key).header("anthropic-version", ANTHROPIC_VERSION)
    }

    fn anthropic_post(&self, url: &str, key: &str) -> reqwest::RequestBuilder {
        with_key(self.http.post(url), "x-api-key", key).header("anthropic-version", ANTHROPIC_VERSION)
    }

    /// Sends a request, trying again after a pause when the provider is busy
    /// or the network hiccups, and reads the JSON answer.
    async fn send(
        &self,
        provider: Provider,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<Value, String> {
        self.try_send(provider, request).await.map_err(|(_, message)| message)
    }

    /// The same, saying the status of a failure when there was one.
    async fn try_send(
        &self,
        provider: Provider,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<Value, (Option<u16>, String)> {
        let mut last = (None, String::new());
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(if attempt == 1 { 1 } else { 4 })).await;
            }
            let response = match request().send().await {
                Ok(response) => response,
                Err(e) if e.is_timeout() => {
                    return Err((None, format!("{} didn't answer in time. Try again.", self.who(provider))));
                }
                Err(e) if e.is_connect() => {
                    last = (None, self.unreachable(provider, &e));
                    continue;
                }
                Err(e) => {
                    return Err((None, self.unreachable(provider, &e)));
                }
            };
            let status = response.status().as_u16();
            let wait =
                response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
            let text = response
                .text()
                .await
                .map_err(|e| (None, format!("{} sent an unreadable answer: {e}", self.who(provider))))?;
            if (200..300).contains(&status) {
                return serde_json::from_str(&text).map_err(|e| {
                    (None, format!("{} sent an answer that isn't JSON: {e}", self.who(provider)))
                });
            }
            last = (Some(status), http_error(self.who(provider), status, &text));
            let busy = matches!(status, 429 | 500 | 502 | 503 | 504 | 529);
            // A long wait is better reported than sat through.
            if !busy || wait.is_some_and(|s| s > 10) {
                break;
            }
            if let Some(seconds) = wait {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
            }
        }
        Err(last)
    }

    /// Why nothing could be asked, in words that fit whose server it is.
    fn unreachable(&self, provider: Provider, error: &reqwest::Error) -> String {
        let cause = root_cause(error);
        match &self.endpoint {
            Some(address) if cause.to_ascii_lowercase().contains("certificate") => {
                format!("Couldn't connect securely to {address}: {cause}")
            }
            Some(address) => format!("Nothing answered at {address}. Is the server running?"),
            None => format!("Couldn't reach {}: {cause}", provider.name()),
        }
    }
}

/// A key as a bearer token; an endpoint of the user's own may need none.
fn bearer(request: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
    if key.is_empty() { request } else { request.bearer_auth(key) }
}

/// A key in a header of its own, likewise.
fn with_key(request: reqwest::RequestBuilder, header: &str, key: &str) -> reqwest::RequestBuilder {
    if key.is_empty() { request } else { request.header(header, key) }
}

/// What a failed request means, in words that say what to do.
fn http_error(name: &str, status: u16, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| body.chars().take(200).collect());
    let bad_key = detail.contains("API key not valid") || detail.contains("API_KEY_INVALID");
    // DeepSeek says so with a 402, Z.ai with a 429 that waiting won't cure.
    let no_credit = status == 402 || (status == 429 && detail.to_ascii_lowercase().contains("balance"));
    match status {
        300..=399 => format!(
            "{name} sends this on to another address, which OttoSQL doesn't follow, so your key can't \
             end up somewhere you didn't choose. Put the final address in Settings → AI."
        ),
        _ if no_credit => {
            format!("{name} says this account is out of credit: {detail} Add some, then try again.")
        }
        401 | 403 => format!("{name} refused the API key: {detail} Check it in Settings → AI."),
        400 if bad_key => format!("{name} refused the API key: {detail} Check it in Settings → AI."),
        404 => {
            format!("{name} doesn't offer that model to this key: {detail} Pick another in Settings → AI.")
        }
        429 => format!("{name}'s rate limit was reached: {detail} Wait a moment and try again."),
        529 | 503 => format!("{name} is overloaded right now. Try again in a moment."),
        _ => format!("{name} returned an error ({status}): {detail}"),
    }
}

fn root_cause(err: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = err;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

/// OpenRouter models that take text and write it.
fn writes_text(model: &Value) -> bool {
    let has = |list: &Value| list.as_array().is_some_and(|l| l.iter().any(|m| m == "text"));
    has(&model["architecture"]["input_modalities"]) && has(&model["architecture"]["output_modalities"])
}

/// "$4 / $20 per million tokens in / out", from OpenRouter's prices per
/// token; "Free" when both are nothing, `None` when it doesn't say (a router's
/// price varies with the model it picks).
fn per_million(pricing: &Value) -> Option<String> {
    let price = |key: &str| pricing[key].as_str()?.parse::<f64>().ok().filter(|p| *p >= 0.0).map(|p| p * 1e6);
    let (input, output) = (price("prompt")?, price("completion")?);
    if input == 0.0 && output == 0.0 {
        return Some("Free".into());
    }
    Some(format!("{} / {} per million tokens in / out", dollars(input), dollars(output)))
}

/// "$4", "$0.10", "$0.075".
fn dollars(amount: f64) -> String {
    let text = format!("{amount:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text.split_once('.') {
        Some((_, cents)) if cents.len() == 1 => format!("${text}0"),
        _ => format!("${text}"),
    }
}

/// OpenAI lists every model; these are the ones that chat.
fn openai_chat_model(id: &str) -> bool {
    let family = id.starts_with("gpt-")
        || id.starts_with("chatgpt-")
        || (id.starts_with('o') && id[1..].starts_with(|c: char| c.is_ascii_digit()));
    const NOT_CHAT: &[&str] = &[
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "image",
        "embedding",
        "search",
        "moderation",
        "instruct",
        "codex",
        "computer-use",
        "deep-research",
    ];
    family && !NOT_CHAT.iter().any(|word| id.contains(word))
}

/// Z.ai's models that chat, should it list none itself, strongest first. From
/// its price list, 2026-11-01.
const GLM_MODELS: &[&str] =
    &["glm-5.3", "glm-5.3-flashx", "glm-5.3-flash", "glm-5.1", "glm-4.7", "glm-4.7-flash"];

/// Z.ai lists models for images, speech and embeddings too.
fn glm_chat_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    const NOT_CHAT: &[&str] = &["image", "video", "embedding", "asr", "tts", "ocr"];
    id.starts_with("glm-") && !NOT_CHAT.iter().any(|word| id.contains(word))
}

/// 5 and 3 from "glm-5.3-flash", to put the newest first.
fn glm_version(id: &str) -> (u32, u32) {
    let rest = id.get(4..).unwrap_or_default();
    let digits = rest.split(|c: char| !c.is_ascii_digit() && c != '.').next().unwrap_or_default();
    let mut parts = digits.split('.').map(|part| part.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

fn gemini_chat_model(id: &str) -> bool {
    const NOT_CHAT: &[&str] = &["embedding", "image", "tts", "audio", "live", "aqa"];
    id.starts_with("gemini") && !NOT_CHAT.iter().any(|word| id.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A local HTTP server that answers each request with the next canned
    /// (status, body), and keeps what it was sent.
    struct Mock {
        url: String,
        seen: Arc<Mutex<Vec<String>>>,
    }

    async fn mock(answers: Vec<(u16, &'static str)>) -> Mock {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                kept.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        Mock { url, seen }
    }

    fn turns() -> Vec<Turn> {
        vec![
            Turn { from_user: true, text: "first".into(), raw: None },
            Turn {
                from_user: false,
                text: "answer".into(),
                raw: Some(
                    json!([{"type": "thinking", "thinking": "", "signature": "sig"}, {"type": "text", "text": "answer"}]),
                ),
            },
            Turn { from_user: true, text: "second".into(), raw: None },
        ]
    }

    #[tokio::test]
    async fn claude_gets_the_conversation_and_its_thinking_back_unchanged() {
        let server = mock(vec![(
            200,
            r#"{"content":[{"type":"thinking","thinking":"","signature":"s2"},{"type":"text","text":"```sql\nselect 1;\n```"}],"stop_reason":"end_turn"}"#,
        )])
        .await;
        let api = Api::at(&server.url);
        let reply = api
            .complete(Provider::Anthropic, " sk-ant-x ", "claude-opus-5-5", "SYSTEM", &turns())
            .await
            .unwrap();
        assert_eq!(reply.text, "```sql\nselect 1;\n```");
        assert_eq!(reply.raw.unwrap()[0]["signature"], "s2");
        let seen = server.seen.lock().unwrap()[0].clone();
        assert!(seen.starts_with("POST /v1/messages "), "{seen}");
        assert!(
            seen.contains("x-api-key: sk-ant-x\r\n") && seen.contains("anthropic-version: 2026-10-21"),
            "{seen}"
        );
        let body: Value = serde_json::from_str(&seen[seen.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["messages"][1]["content"][0]["signature"], "sig");
        assert_eq!(body["messages"][2], json!({"role": "user", "content": "second"}));
        assert!(body.get("temperature").is_none());
    }

    #[tokio::test]
    async fn openai_and_gemini_get_plain_turns() {
        let server = mock(vec![
            (200, r#"{"choices":[{"message":{"content":"hi"},"finish_reason":"length"}]}"#),
            (200, r#"{"candidates":[{"content":{"parts":[{"text":"plan","thought":true},{"text":"ok"}]},"finishReason":"STOP"}]}"#),
        ])
        .await;
        let api = Api::at(&server.url);
        let reply = api.complete(Provider::OpenAi, "sk-x", "gpt-x", "SYSTEM", &turns()).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.cut), ("hi", true));
        let reply = api.complete(Provider::Google, "AIza", "gemini-x", "SYSTEM", &turns()).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.cut), ("ok", false));
        let seen = server.seen.lock().unwrap().clone();
        assert!(seen[0].contains("authorization: Bearer sk-x"), "{}", seen[0]);
        assert!(seen[0].contains(r#"{"content":"SYSTEM","role":"system"}"#), "{}", seen[0]);
        assert!(seen[1].starts_with("POST /v1beta/models/gemini-x:generateContent "), "{}", seen[1]);
        assert!(
            seen[1].contains(r#""role":"model""#) && seen[1].contains("x-goog-api-key: AIza"),
            "{}",
            seen[1]
        );
    }

    #[tokio::test]
    async fn errors_say_what_to_do_and_busy_servers_are_tried_again() {
        let server = mock(vec![
            (
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            ),
            (529, r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#),
            (200, r#"{"content":[{"type":"text","text":"done"}],"stop_reason":"end_turn"}"#),
            (200, r#"{"content":[],"stop_reason":"refusal"}"#),
        ])
        .await;
        let api = Api::at(&server.url);
        let err = api.complete(Provider::Anthropic, "k", "m", "s", &turns()).await.unwrap_err();
        assert!(err.contains("refused the API key") && err.contains("Settings → AI"), "{err}");
        let reply = api.complete(Provider::Anthropic, "k", "m", "s", &turns()).await.unwrap();
        assert_eq!(reply.text, "done");
        let err = api.complete(Provider::Anthropic, "k", "m", "s", &turns()).await.unwrap_err();
        assert!(err.contains("declined"), "{err}");
    }

    #[tokio::test]
    async fn openrouter_checks_the_key_lists_priced_models_and_chats() {
        let server = mock(vec![
            (200, r#"{"data":{"label":"sk-or-v1-abc","limit":null}}"#),
            (
                200,
                r#"{"data":[
                {"id":"moonshotai/kimi-k3","name":"MoonshotAI: Kimi K3","pricing":{"prompt":"0.0000006","completion":"0.0000025"},
                 "architecture":{"input_modalities":["text"],"output_modalities":["text"]}},
                {"id":"anthropic/claude-opus-5.5","name":"Anthropic: Claude Opus 5.5","pricing":{"prompt":"0.000004","completion":"0.00002"},
                 "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]}},
                {"id":"anthropic/claude-opus-5.5:batch","name":"Anthropic: Claude Opus 5.5 (batch)","pricing":{"prompt":"0.000002","completion":"0.00001"},
                 "architecture":{"input_modalities":["text"],"output_modalities":["text"]}},
                {"id":"acme/painter","name":"Acme: Painter","pricing":{"prompt":"0","completion":"0"},
                 "architecture":{"input_modalities":["text"],"output_modalities":["image"]}},
                {"id":"acme/tiny:free","name":"Acme: Tiny (free)","pricing":{"prompt":"0","completion":"0"},
                 "architecture":{"input_modalities":["text"],"output_modalities":["text"]}},
                {"id":"openrouter/auto","name":"Auto Router","pricing":{"prompt":"-1","completion":"-1"},
                 "architecture":{"input_modalities":["text"],"output_modalities":["text"]}}
            ]}"#,
            ),
            (200, r#"{"choices":[{"message":{"content":"```sql\nselect 1;\n```"},"finish_reason":"stop"}]}"#),
            (200, r#"{"error":{"code":502,"message":"Provider returned error"}}"#),
        ])
        .await;
        let api = Api::at(&server.url);
        let models = api.models(Provider::OpenRouter, "sk-or-v1-abc").await.unwrap();
        let listed: Vec<(&str, Option<&str>)> =
            models.iter().map(|m| (m.id.as_str(), m.price.as_deref())).collect();
        assert_eq!(
            listed,
            [
                ("moonshotai/kimi-k3", Some("$0.60 / $2.50 per million tokens in / out")),
                ("anthropic/claude-opus-5.5", Some("$4 / $20 per million tokens in / out")),
                ("acme/tiny:free", Some("Free")),
                ("openrouter/auto", None),
            ]
        );
        assert_eq!(preferred(Provider::OpenRouter, &models).as_deref(), Some("anthropic/claude-opus-5.5"));
        assert_eq!(preferred(Provider::OpenRouter, &models[..1]).as_deref(), Some("moonshotai/kimi-k3"));

        let reply = api
            .complete(Provider::OpenRouter, "sk-or-v1-abc", "anthropic/claude-opus-5.5", "SYSTEM", &turns())
            .await;
        assert_eq!(
            reply.unwrap().text,
            "```sql
select 1;
```"
        );
        let err = api.complete(Provider::OpenRouter, "sk-or-v1-abc", "m", "s", &turns()).await.unwrap_err();
        assert_eq!(err, "OpenRouter returned an error: Provider returned error");

        let seen = server.seen.lock().unwrap().clone();
        assert!(
            seen[0].starts_with("GET /v1/key ") && seen[0].contains("authorization: Bearer sk-or-v1-abc"),
            "{}",
            seen[0]
        );
        assert!(
            seen[2].starts_with("POST /v1/chat/completions ")
                && seen[2].contains("x-openrouter-title: OttoSQL"),
            "{}",
            seen[2]
        );
        assert!(seen[2].contains(r#""model":"anthropic/claude-opus-5.5""#), "{}", seen[2]);
    }

    #[test]
    fn prices_read_as_dollars() {
        assert_eq!(
            (dollars(4.0), dollars(0.1), dollars(0.075), dollars(15.5)),
            ("$4".into(), "$0.10".into(), "$0.075".into(), "$15.50".into())
        );
    }

    #[tokio::test]
    async fn model_lists_are_filtered_to_chat_models() {
        let server = mock(vec![
            (200, r#"{"data":[{"id":"claude-opus-5-5","display_name":"Claude Opus 5.5"},{"id":"claude-opus-4-8","display_name":"Claude Opus 4.8"}]}"#),
            (200, r#"{"data":[{"id":"gpt-4.1","created":1},{"id":"text-embedding-3-small","created":3},{"id":"gpt-5","created":2},{"id":"gpt-4o-realtime-preview","created":4},{"id":"o3","created":0}]}"#),
            (200, r#"{"models":[{"name":"models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro","supportedGenerationMethods":["generateContent"]},{"name":"models/text-embedding-004","supportedGenerationMethods":["embedContent"]},{"name":"models/gemini-2.5-flash","displayName":"Gemini 2.5 Flash","supportedGenerationMethods":["generateContent","countTokens"]}]}"#),
        ])
        .await;
        let api = Api::at(&server.url);
        let ids = |models: Vec<Model>| models.into_iter().map(|m| m.id).collect::<Vec<_>>();
        let claude = ids(api.models(Provider::Anthropic, "k").await.unwrap());
        assert_eq!(claude, ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-opus-4-8"]);
        assert_eq!(ids(api.models(Provider::OpenAi, "k").await.unwrap()), ["gpt-5", "gpt-4.1", "o3"]);
        assert_eq!(
            ids(api.models(Provider::Google, "k").await.unwrap()),
            ["gemini-2.5-pro", "gemini-2.5-flash"]
        );
        assert_eq!(api.models(Provider::Google, " ").await.unwrap_err(), "Paste a key first.");
    }
}

#[cfg(test)]
mod more_providers {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A local server that answers each request in turn, and keeps them.
    pub(super) async fn serve(answers: Vec<(u16, &'static str)>) -> (Api, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Api::at(&format!("http://{}", listener.local_addr().unwrap()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    let Some(end) = text.find("\r\n\r\n") else { continue };
                    let length = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok()
                        })
                        .unwrap_or(0usize);
                    if request.len() >= end + 4 + length || n == 0 {
                        break;
                    }
                }
                kept.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (api, seen)
    }

    pub(super) fn question() -> Vec<Turn> {
        vec![
            Turn { from_user: true, text: "first".into(), raw: None },
            Turn { from_user: false, text: "answer".into(), raw: None },
            Turn { from_user: true, text: "second".into(), raw: None },
        ]
    }

    fn ids(models: Vec<Model>) -> Vec<String> {
        models.into_iter().map(|m| m.id).collect()
    }

    #[test]
    fn the_real_addresses_are_the_ones_their_docs_give() {
        let api = Api::default();
        assert_eq!(api.deepseek, "https://api.deepseek.com");
        assert_eq!(api.zai, "https://api.z.ai/api/paas/v4");
    }

    #[tokio::test]
    async fn deepseek_lists_its_models_strongest_first_and_chats() {
        let (api, seen) = serve(vec![
            (
                200,
                r#"{"object":"list","data":[
                    {"id":"deepseek-flash","object":"model","owned_by":"deepseek","name":"DeepSeek-V4.1-Flash","output_modalities":["text"]},
                    {"id":"deepseek-v4-pro","object":"model","owned_by":"deepseek","name":"DeepSeek-V4-Pro","output_modalities":["text"]},
                    {"id":"deepseek-pictures","object":"model","owned_by":"deepseek","output_modalities":["image"]}]}"#,
            ),
            (
                200,
                r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","reasoning_content":"thinking it over","content":"SELECT 1"}}]}"#,
            ),
        ])
        .await;
        let models = api.models(Provider::DeepSeek, " sk-x ").await.unwrap();
        assert_eq!(models[0].name, "DeepSeek-V4-Pro");
        assert_eq!(ids(models.clone()), ["deepseek-v4-pro", "deepseek-flash"]);
        assert_eq!(preferred(Provider::DeepSeek, &models).as_deref(), Some("deepseek-v4-pro"));

        let reply =
            api.complete(Provider::DeepSeek, "sk-x", "deepseek-v4-pro", "SYSTEM", &question()).await.unwrap();
        assert_eq!(reply.text, "SELECT 1", "the answer, without the thinking");
        assert!(!reply.cut);

        let seen = seen.lock().unwrap();
        let (list, chat) = (seen[0].to_ascii_lowercase(), seen[1].to_ascii_lowercase());
        assert!(list.starts_with("get /models "), "{list}");
        assert!(list.contains("authorization: bearer sk-x"), "{list}");
        assert!(chat.starts_with("post /chat/completions "), "{chat}");
        let body: Value = serde_json::from_str(chat.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["model"], "deepseek-v4-pro");
        assert_eq!(body["messages"][0], json!({"role": "system", "content": "system"}));
        assert_eq!(body["messages"].as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn zai_lists_chat_models_newest_first_and_chats() {
        let (api, seen) = serve(vec![
            (
                200,
                r#"{"data":[{"id":"glm-4.7-flash"},{"id":"glm-5"},{"id":"glm-5.3-flash"},{"id":"glm-image"},
                    {"id":"embedding-3"},{"id":"glm-asr-2512"},{"id":"cogview-4"},{"id":"glm-5.3"},{"id":"glm-5.2"}]}"#,
            ),
            (
                200,
                r#"{"choices":[{"finish_reason":"length","message":{"role":"assistant","reasoning_content":"hm","content":"SELECT"}}]}"#,
            ),
        ])
        .await;
        let models = api.models(Provider::Zai, "id.secret").await.unwrap();
        assert_eq!(ids(models.clone()), ["glm-5.3", "glm-5.3-flash", "glm-5.2", "glm-5", "glm-4.7-flash"]);
        assert_eq!(preferred(Provider::Zai, &models).as_deref(), Some("glm-5.3"));

        let reply = api.complete(Provider::Zai, "id.secret", "glm-5.3", "SYSTEM", &question()).await.unwrap();
        assert_eq!(reply.text, "SELECT");
        assert!(reply.cut, "cut off, and it says so");

        let seen = seen.lock().unwrap();
        assert!(seen[0].starts_with("GET /models "), "{}", seen[0]);
        assert!(seen[1].starts_with("POST /chat/completions "), "{}", seen[1]);
    }

    #[tokio::test]
    async fn zai_with_no_model_list_still_offers_its_models() {
        let (api, _) = serve(vec![(404, r#"{"error":{"message":"Not Found"}}"#)]).await;
        let models = api.models(Provider::Zai, "id.secret").await.unwrap();
        assert_eq!(models[0].id, "glm-5.3");
        assert!(models.iter().all(|m| glm_chat_model(&m.id)));
    }

    #[tokio::test]
    async fn zai_with_a_bad_key_says_so_rather_than_falling_back() {
        let (api, _) =
            serve(vec![(401, r#"{"error":{"code":"1000","message":"Authentication Failed"}}"#)]).await;
        let err = api.models(Provider::Zai, "nope").await.unwrap_err();
        assert!(err.starts_with("Z.ai refused the API key"), "{err}");
    }

    #[tokio::test]
    async fn being_out_of_credit_says_so_rather_than_to_wait() {
        let (api, _) = serve(vec![(402, r#"{"error":{"message":"Insufficient Balance"}}"#)]).await;
        let err = api.complete(Provider::DeepSeek, "k", "m", "s", &question()).await.unwrap_err();
        assert!(err.contains("out of credit"), "{err}");

        // Tried three times, as any 429 is.
        let credit =
            (429, r#"{"error":{"code":"1113","message":"Insufficient balance or no resource package."}}"#);
        let (api, _) = serve(vec![credit, credit, credit]).await;
        let err = api.complete(Provider::Zai, "k", "m", "s", &question()).await.unwrap_err();
        assert!(err.contains("out of credit") && !err.contains("rate limit"), "{err}");
    }

    #[tokio::test]
    async fn their_ways_of_stopping_are_said_plainly() {
        for (finish, expect) in [
            ("sensitive", "content filter"),
            ("network_error", "returned an error"),
            ("aborted", "returned an error"),
            ("insufficient_system_resource", "overloaded"),
            ("model_context_window_exceeded", "too long for this model"),
        ] {
            let body =
                format!(r#"{{"choices":[{{"finish_reason":"{finish}","message":{{"content":""}}}}]}}"#);
            let (api, _) = serve(vec![(200, Box::leak(body.into_boxed_str()))]).await;
            let err = api.complete(Provider::Zai, "k", "m", "s", &question()).await.unwrap_err();
            assert!(err.contains(expect), "{finish}: {err}");
        }
    }

    #[test]
    fn versions_sort_as_numbers() {
        assert_eq!(glm_version("glm-5.3-flash"), (5, 3));
        assert_eq!(glm_version("glm-5"), (5, 0));
        assert_eq!(glm_version("glm-4-32b-0414-128k"), (4, 0));
        assert_eq!(glm_version("glm-5v-turbo"), (5, 0));
        assert!(glm_version("glm-5.10") > glm_version("glm-5.3"));
    }
}

#[cfg(test)]
mod custom_endpoints {
    use super::more_providers::{question, serve};
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn ids(models: Vec<Model>) -> Vec<String> {
        models.into_iter().map(|m| m.id).collect()
    }

    /// The server `serve` started, at the address `Api::at` gave every provider.
    fn address(api: &Api) -> String {
        api.anthropic.clone()
    }

    #[test]
    fn an_address_is_judged_before_it_is_used_or_saved() {
        assert_eq!(Address::of("   "), Address::Empty);
        for fine in [
            "https://gw.acme.example",
            "https://gw.acme.example/v1/",
            " https://gw.acme.example ",
            "http://localhost:11434/v1",
            "http://LOCALHOST:1234",
            "http://127.0.0.1:8000",
            "http://[::1]:8000/v1",
        ] {
            assert_eq!(Address::of(fine), Address::Fine, "{fine}");
            assert!(Address::of(fine).usable());
        }
        for plain in ["http://10.0.4.7:8000/v1", "http://gw.acme.example", "HTTP://gw.acme.example"] {
            assert_eq!(Address::of(plain), Address::NotEncrypted, "{plain}");
            assert!(Address::of(plain).usable());
        }
        for (bad, says) in [
            ("localhost:11434", "Start the address"),
            ("gw.acme.example", "Start the address"),
            ("ftp://gw.acme.example", "Start the address"),
            ("https://", "isn't a web address"),
            ("https://me:secret@gw.acme.example", "password"),
            ("https://token@gw.acme.example", "password"),
            ("https://gw.acme.example/v1?key=secret", "after the ?"),
            ("https://gw.acme.example/#key", "after the ?"),
        ] {
            let judged = Address::of(bad);
            assert!(!judged.usable(), "{bad}");
            assert!(matches!(judged, Address::Refused(why) if why.contains(says)), "{bad}: {judged:?}");
        }
    }

    #[test]
    fn an_address_can_end_in_the_apis_version_or_not() {
        let api = Api::default();
        for (typed, base) in [
            ("https://gw.example", "https://gw.example/v1"),
            ("https://gw.example/", "https://gw.example/v1"),
            ("https://gw.example/v1", "https://gw.example/v1"),
            ("https://gw.example/v1/", "https://gw.example/v1"),
            ("https://gw.example/openai", "https://gw.example/openai/v1"),
            ("https://gw.example/openai/v1", "https://gw.example/openai/v1"),
            ("https://gw.example/api/paas/v4", "https://gw.example/api/paas/v4"),
            ("https://gw.example/v1beta/openai", "https://gw.example/v1beta/openai"),
            // Its name, not its version.
            ("http://v1.example", "http://v1.example/v1"),
        ] {
            assert_eq!(api.through(Provider::Custom, Some(typed)).custom, base, "{typed}");
            assert_eq!(api.through(Provider::OpenAi, Some(typed)).openai, base, "{typed}");
        }
        let anthropic = |typed| api.through(Provider::Anthropic, Some(typed)).anthropic;
        assert_eq!(anthropic("https://gw.example"), "https://gw.example");
        assert_eq!(anthropic("https://gw.example/v1/"), "https://gw.example");
        let google = |typed| api.through(Provider::Google, Some(typed)).google;
        assert_eq!(google("https://gw.example/gemini/v1beta/"), "https://gw.example/gemini");
        let zai = api.through(Provider::Zai, Some("https://api.z.ai/api/coding/paas/v4/"));
        assert_eq!(zai.zai, "https://api.z.ai/api/coding/paas/v4");
    }

    #[test]
    fn openrouter_and_a_provider_with_no_endpoint_stay_where_they_are() {
        let api = Api::default();
        let router = api.through(Provider::OpenRouter, Some("https://gw.example"));
        assert_eq!(router.openrouter, Provider::OpenRouter.address());
        assert_eq!(router.endpoint, None);
        let own = api.through(Provider::OpenAi, None);
        assert_eq!(own.openai, "https://api.openai.com/v1");
        assert_eq!(own.who(Provider::OpenAi), "OpenAI");
        // The rest of an Api's own addresses don't move either.
        assert_eq!(api.through(Provider::OpenAi, Some("https://gw.example")).anthropic, api.anthropic);
    }

    #[tokio::test]
    async fn a_custom_server_lists_all_it_has_in_its_own_order_and_needs_no_key() {
        let (api, seen) = serve(vec![
            (200, r#"{"object":"list","data":[{"id":"qwen3:8b"},{"id":"llama3.2"},{"id":"nomic-embed"}]}"#),
            (200, r#"{"choices":[{"finish_reason":"stop","message":{"content":"SELECT 1"}}]}"#),
        ])
        .await;
        let api = api.through(Provider::Custom, Some(&format!("{}/v1/", address(&api))));
        let models = api.models(Provider::Custom, "  ").await.unwrap();
        assert_eq!(ids(models.clone()), ["qwen3:8b", "llama3.2", "nomic-embed"]);
        assert_eq!(preferred(Provider::Custom, &models).as_deref(), Some("qwen3:8b"), "the first it lists");
        let reply = api.complete(Provider::Custom, "", "llama3.2", "SYSTEM", &question()).await.unwrap();
        assert_eq!(reply.text, "SELECT 1");
        let seen = seen.lock().unwrap();
        assert!(seen[0].starts_with("GET /v1/models "), "{}", seen[0]);
        assert!(seen[1].starts_with("POST /v1/chat/completions "), "{}", seen[1]);
        assert!(seen[1].contains(r#""model":"llama3.2""#), "{}", seen[1]);
        assert!(seen.iter().all(|r| !r.to_ascii_lowercase().contains("authorization")), "{seen:?}");
    }

    #[tokio::test]
    async fn each_format_sends_a_key_only_when_there_is_one() {
        for (provider, header) in [
            (Provider::Custom, "authorization: Bearer gw-1"),
            (Provider::OpenAi, "authorization: Bearer gw-1"),
            (Provider::DeepSeek, "authorization: Bearer gw-1"),
            (Provider::Zai, "authorization: Bearer gw-1"),
            (Provider::Anthropic, "x-api-key: gw-1"),
            (Provider::Google, "x-goog-api-key: gw-1"),
        ] {
            let (api, seen) =
                serve(vec![(200, r#"{"data":[],"models":[]}"#), (200, r#"{"data":[],"models":[]}"#)]).await;
            let api = api.through(provider, Some(&address(&api)));
            api.models(provider, "gw-1").await.unwrap();
            api.models(provider, "").await.unwrap();
            let seen = seen.lock().unwrap();
            assert!(seen[0].contains(header), "{provider:?}: {}", seen[0]);
            let name = header.split(':').next().unwrap();
            assert!(!seen[1].contains(&format!("{name}:")), "{provider:?}: {}", seen[1]);
        }
    }

    #[tokio::test]
    async fn at_an_endpoint_a_providers_list_is_not_filtered_or_reordered() {
        let (api, _) =
            serve(vec![(200, r#"{"data":[{"id":"zeta","created":1},{"id":"llama3","created":9}]}"#)]).await;
        let openai = api.through(Provider::OpenAi, Some(&address(&api)));
        assert_eq!(ids(openai.models(Provider::OpenAi, "k").await.unwrap()), ["zeta", "llama3"]);

        let (api, _) = serve(vec![(200, r#"{"data":[{"id":"house-claude"}]}"#)]).await;
        let claude = api.through(Provider::Anthropic, Some(&address(&api)));
        assert_eq!(
            ids(claude.models(Provider::Anthropic, "k").await.unwrap()),
            ["house-claude"],
            "no known ones added"
        );

        let (api, _) = serve(vec![(
            200,
            r#"{"models":[{"name":"models/house"},{"name":"bare"},{"name":"models/gemini-x"}]}"#,
        )])
        .await;
        let google = api.through(Provider::Google, Some(&address(&api)));
        assert_eq!(ids(google.models(Provider::Google, "k").await.unwrap()), ["house", "bare", "gemini-x"]);

        let (api, _) = serve(vec![(200, r#"{"data":[{"id":"house"},{"id":"glm-5.3"}]}"#)]).await;
        let zai = api.through(Provider::Zai, Some(&address(&api)));
        assert_eq!(
            ids(zai.models(Provider::Zai, "k").await.unwrap()),
            ["glm-5.3", "house"],
            "strongest still first"
        );
    }

    #[tokio::test]
    async fn an_endpoint_with_no_list_is_not_a_failure_but_a_bad_key_is() {
        for status in [404, 405, 501] {
            let (api, _) = serve(vec![(status, r#"{"error":{"message":"no such route"}}"#)]).await;
            let api = api.through(Provider::Custom, Some(&address(&api)));
            assert_eq!(api.models(Provider::Custom, "").await.unwrap(), [], "{status}");
        }
        let (api, _) = serve(vec![(200, r#"{"object":"list","data":[]}"#)]).await;
        let api = api.through(Provider::Custom, Some(&address(&api)));
        assert_eq!(api.models(Provider::Custom, "").await.unwrap(), []);

        let (api, _) = serve(vec![(401, r#"{"error":{"message":"bad key"}}"#)]).await;
        let api = api.through(Provider::OpenAi, Some(&address(&api)));
        let err = api.models(Provider::OpenAi, "nope").await.unwrap_err();
        assert!(err.starts_with("The endpoint refused the API key"), "{err}");

        // A page that isn't an API at all.
        let (api, _) = serve(vec![(200, "<html>Welcome</html>")]).await;
        let api = api.through(Provider::Custom, Some(&address(&api)));
        let err = api.models(Provider::Custom, "").await.unwrap_err();
        assert!(err.starts_with("The endpoint sent an answer that isn't JSON"), "{err}");

        // The provider's own list still has to be there.
        let (api, _) = serve(vec![(404, r#"{"error":{"message":"gone"}}"#)]).await;
        assert!(api.models(Provider::OpenAi, "k").await.is_err());
    }

    #[tokio::test]
    async fn custom_with_no_address_says_so_rather_than_asking_anyone() {
        let err = Api::default().models(Provider::Custom, "").await.unwrap_err();
        assert_eq!(err, "Type the endpoint's address first.");
    }

    #[tokio::test]
    async fn a_coding_plan_address_keeps_its_own_path() {
        let (api, seen) = serve(vec![(200, r#"{"data":[{"id":"glm-5.3"}]}"#)]).await;
        let api = api.through(Provider::Zai, Some(&format!("{}/api/coding/paas/v4", address(&api))));
        assert_eq!(ids(api.models(Provider::Zai, "k").await.unwrap()), ["glm-5.3"]);
        assert!(seen.lock().unwrap()[0].starts_with("GET /api/coding/paas/v4/models "));
    }

    #[tokio::test]
    async fn nothing_answering_names_the_address() {
        // A port that was free a moment ago, with nothing on it now.
        let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let typed = format!("http://{free}/v1");
        let api = Api::default().through(Provider::Custom, Some(&typed));
        let err = api.models(Provider::Custom, "").await.unwrap_err();
        assert_eq!(err, format!("Nothing answered at {typed}. Is the server running?"));
    }

    /// A server that answers with these whole responses in turn, and keeps
    /// the requests.
    async fn answering(answers: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        tokio::spawn(async move {
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap();
                kept.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).into_owned());
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (url, seen)
    }

    fn redirect(to: &str) -> String {
        format!("HTTP/1.1 307 X\r\nconnection: close\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")
    }

    /// x-api-key isn't one of the headers a client drops on the way elsewhere.
    #[tokio::test]
    async fn a_key_does_not_follow_a_redirect_to_another_address() {
        let (elsewhere, reached) = answering(vec![redirect("/unused")]).await;
        let (gateway, seen) = answering(vec![redirect(&format!("{elsewhere}/v1/models"))]).await;
        let api = Api::default().through(Provider::Anthropic, Some(&gateway));
        let err = api.models(Provider::Anthropic, "sk-real").await.unwrap_err();
        assert!(err.contains("doesn't follow"), "{err}");
        assert!(seen.lock().unwrap()[0].contains("x-api-key: sk-real"));
        assert!(reached.lock().unwrap().is_empty(), "never asked");
    }

    #[tokio::test]
    async fn a_redirect_within_the_same_server_is_followed() {
        let ok = r#"{"data":[{"id":"m"}]}"#;
        let (gateway, seen) = answering(vec![
            redirect("/moved/models"),
            format!("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{ok}", ok.len()),
        ])
        .await;
        let api = Api::default().through(Provider::Custom, Some(&gateway));
        assert_eq!(ids(api.models(Provider::Custom, "").await.unwrap()), ["m"]);
        assert!(seen.lock().unwrap()[1].starts_with("GET /moved/models "));
    }
}

#[cfg(test)]
mod network {
    use super::*;

    /// A local OpenAI-compatible server lists its models and answers. Only with
    /// `OTTOSQL_TEST_OLLAMA` set to its address (`http://127.0.0.1:11434/v1`, say).
    #[tokio::test]
    async fn a_real_openai_compatible_server_lists_and_answers() {
        let Ok(address) = std::env::var("OTTOSQL_TEST_OLLAMA") else {
            eprintln!("OTTOSQL_TEST_OLLAMA not set; skipping");
            return;
        };
        let api = Api::default().through(Provider::Custom, Some(&address));
        let models = api.models(Provider::Custom, "").await.unwrap();
        let model = &models.first().expect("a model pulled on that server").id;
        let turns = [Turn { from_user: true, text: "Reply with the word hello.".into(), raw: None }];
        let reply = api.complete(Provider::Custom, "", model, "Answer briefly.", &turns).await.unwrap();
        assert!(!reply.text.trim().is_empty(), "{model}: {reply:?}");
        eprintln!("{model} said: {}", reply.text);
    }

    /// Reaches the real APIs over TLS with keys that can't work, so it costs
    /// nothing. Only with `OTTOSQL_TEST_NETWORK=1`, so the suite runs offline.
    #[tokio::test]
    async fn tls_reaches_the_real_apis() {
        if std::env::var("OTTOSQL_TEST_NETWORK").as_deref() != Ok("1") {
            eprintln!("OTTOSQL_TEST_NETWORK not set; skipping");
            return;
        }
        let api = Api::default();
        let err = api.models(Provider::Anthropic, "sk-ant-not-a-key").await.unwrap_err();
        assert!(err.contains("refused the API key"), "{err}");
        let err = api.models(Provider::OpenRouter, "sk-or-v1-not-a-key").await.unwrap_err();
        assert!(err.contains("OpenRouter refused the API key"), "{err}");
        let err = api.models(Provider::DeepSeek, "sk-not-a-key").await.unwrap_err();
        assert!(err.contains("DeepSeek refused the API key"), "{err}");
        let err = api.models(Provider::Zai, "not.a-key").await.unwrap_err();
        assert!(err.contains("Z.ai refused the API key"), "{err}");
    }
}
