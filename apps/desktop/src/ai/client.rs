//! One small chat interface over the four providers a user can bring a key
//! for. Every provider's own message format is kept as it came, because some
//! refuse a turn that is played back with parts missing.

use super::tools;
use crate::backend::ai_keyring;
use crate::settings;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::Duration;

const MAX_TOKENS: u32 = 16_000;

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .unwrap_or_default()
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    OpenAi,
    Anthropic,
    Google,
    Groq,
}

impl Vendor {
    pub const ALL: [Self; 4] = [Self::OpenAi, Self::Anthropic, Self::Google, Self::Groq];

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|vendor| vendor.id() == id)
    }

    /// As the settings and the keyring know it.
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
            Self::Groq => "groq",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Google => "Google AI",
            Self::Groq => "Groq",
        }
    }

    pub fn model_name(self) -> &'static str {
        match self {
            Self::OpenAi => "GPT-6 Luna",
            Self::Anthropic => "Claude Haiku 5.5",
            Self::Google => "Gemini 3.6 Flash",
            Self::Groq => "GPT-OSS 20B",
        }
    }

    /// Whether the provider takes this key. Listing models costs nothing.
    pub async fn accepts(self, key: &str) -> bool {
        let request = match self {
            Self::OpenAi => HTTP
                .get("https://api.openai.com/v1/models")
                .bearer_auth(key),
            Self::Groq => HTTP
                .get("https://api.groq.com/openai/v1/models")
                .bearer_auth(key),
            Self::Google => HTTP
                .get("https://generativelanguage.googleapis.com/v1/models")
                .header("x-goog-api-key", key),
            Self::Anthropic => HTTP
                .get("https://api.anthropic.com/v1/models")
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
        };
        let answer = request.timeout(Duration::from_secs(20)).send().await;
        answer.is_ok_and(|answer| answer.status().is_success())
    }

    /// The small, quick model of each: a DJ should answer at once.
    fn model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-6-luna",
            Self::Anthropic => "claude-haiku-5-5",
            Self::Google => "gemini-3.6-flash",
            Self::Groq => "openai/gpt-oss-20b",
        }
    }
}

pub struct Connection {
    vendor: Vendor,
    key: String,
}

/// The provider chosen in the settings, if it is enabled and has a key.
pub async fn connection() -> Option<Connection> {
    let settings = settings::read();
    let active = settings.active_ai_provider?;
    if !settings
        .ai_providers
        .iter()
        .any(|config| config.provider == active && config.enabled)
    {
        return None;
    }
    let vendor = Vendor::from_id(&active)?;
    let key = ai_keyring::get_ai_api_key(active)
        .await
        .ok()
        .filter(|key| !key.is_empty())?;
    Some(Connection { vendor, key })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub from_user: bool,
    pub text: String,
}

#[derive(Debug, PartialEq)]
struct Call {
    id: String,
    name: String,
    input: Value,
}

#[derive(Debug, Default)]
struct Reply {
    text: String,
    calls: Vec<Call>,
    /// The assistant's turn in the provider's own format.
    raw: Value,
}

pub struct Answer {
    pub text: String,
    /// The tools that were used, in order.
    pub used: Vec<String>,
}

impl Connection {
    /// Answers the last turn. With tools, up to `steps` requests are made.
    pub async fn generate(
        &self,
        system: &str,
        turns: &[Turn],
        with_tools: bool,
        steps: usize,
    ) -> Result<Answer, String> {
        let mut messages: Vec<Value> = turns
            .iter()
            .map(|turn| message(self.vendor, turn))
            .collect();
        let mut used = Vec::new();
        let mut text = String::new();
        for step in 1..=steps {
            let response = self.request(system, &messages, with_tools).await?;
            let reply = parse(self.vendor, &response)?;
            text = reply.text;
            if reply.calls.is_empty() || step == steps {
                break;
            }
            messages.push(reply.raw);
            let mut results = Vec::new();
            for call in reply.calls {
                let result = Box::pin(tools::run(&call.name, &call.input)).await;
                used.push(call.name.clone());
                results.push((call, result));
            }
            messages.extend(tool_results(self.vendor, results));
        }
        Ok(Answer { text, used })
    }

    async fn request(
        &self,
        system: &str,
        messages: &[Value],
        with_tools: bool,
    ) -> Result<Value, String> {
        let model = self.vendor.model();
        let body = body(self.vendor, system, messages, with_tools);
        let request = match self.vendor {
            Vendor::OpenAi => {
                HTTP.post("https://api.openai.com/v1/chat/completions").bearer_auth(&self.key)
            }
            Vendor::Groq => {
                HTTP.post("https://api.groq.com/openai/v1/chat/completions").bearer_auth(&self.key)
            }
            Vendor::Anthropic => HTTP
                .post("https://api.anthropic.com/v1/messages")
                .header("x-api-key", &self.key)
                .header("anthropic-version", "2026-10-21"),
            Vendor::Google => HTTP
                .post(format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
                ))
                .header("x-goog-api-key", &self.key),
        };
        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let detail = answer["error"]["message"]
                .as_str()
                .unwrap_or("no details given");
            return Err(format!("The AI provider answered {status}: {detail}"));
        }
        Ok(answer)
    }
}

fn message(vendor: Vendor, turn: &Turn) -> Value {
    match vendor {
        Vendor::Google => json!({
            "role": if turn.from_user { "user" } else { "model" },
            "parts": [{ "text": turn.text }],
        }),
        _ => json!({
            "role": if turn.from_user { "user" } else { "assistant" },
            "content": turn.text,
        }),
    }
}

fn body(vendor: Vendor, system: &str, messages: &[Value], with_tools: bool) -> Value {
    let tools = if with_tools { tools::all() } else { Vec::new() };
    let mut body = match vendor {
        Vendor::OpenAi | Vendor::Groq => {
            let mut all = vec![json!({ "role": "system", "content": system })];
            all.extend_from_slice(messages);
            json!({ "model": vendor.model(), "messages": all })
        }
        Vendor::Anthropic => json!({
            "model": vendor.model(),
            "max_tokens": MAX_TOKENS,
            "system": system,
            "messages": messages,
        }),
        Vendor::Google => json!({
            "systemInstruction": { "parts": [{ "text": system }] },
            "contents": messages,
        }),
    };
    if vendor == Vendor::OpenAi {
        // Chat Completions takes tools only without reasoning.
        body["reasoning_effort"] = "none".into();
    }
    if tools.is_empty() {
        return body;
    }
    body["tools"] = match vendor {
        Vendor::OpenAi | Vendor::Groq => tools
            .iter()
            .map(|tool| {
                json!({ "type": "function", "function": {
                    "name": tool.name, "description": tool.description, "parameters": tool.schema,
                } })
            })
            .collect(),
        Vendor::Anthropic => tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name, "description": tool.description, "input_schema": tool.schema,
                })
            })
            .collect(),
        Vendor::Google => {
            let declarations: Vec<Value> = tools
                .iter()
                .map(|tool| {
                    let mut declaration =
                        json!({ "name": tool.name, "description": tool.description });
                    // Gemini refuses an object schema without properties.
                    if tool.schema["properties"]
                        .as_object()
                        .is_some_and(|all| !all.is_empty())
                    {
                        declaration["parameters"] = tool.schema.clone();
                    }
                    declaration
                })
                .collect();
            json!([{ "functionDeclarations": declarations }])
        }
    };
    body
}

fn parse(vendor: Vendor, response: &Value) -> Result<Reply, String> {
    let string = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let empty = Vec::new();
    let mut reply = Reply::default();
    match vendor {
        Vendor::OpenAi | Vendor::Groq => {
            let message = &response["choices"][0]["message"];
            if !message.is_object() {
                return Err("The AI provider sent no answer".into());
            }
            reply.text = string(&message["content"]);
            for call in message["tool_calls"].as_array().unwrap_or(&empty) {
                let arguments = call["function"]["arguments"].as_str().unwrap_or("{}");
                reply.calls.push(Call {
                    id: string(&call["id"]),
                    name: string(&call["function"]["name"]),
                    input: serde_json::from_str(arguments).unwrap_or(Value::Null),
                });
            }
            reply.raw = json!({ "role": "assistant", "content": message["content"] });
            if !reply.calls.is_empty() {
                reply.raw["tool_calls"] = message["tool_calls"].clone();
            }
        }
        Vendor::Anthropic => {
            if response["stop_reason"] == "refusal" {
                return Err("The AI provider declined to answer this request".into());
            }
            let content = response["content"]
                .as_array()
                .ok_or("The AI provider sent no answer")?;
            for block in content {
                match block["type"].as_str() {
                    Some("text") => reply.text.push_str(block["text"].as_str().unwrap_or("")),
                    // Cut off midway, a call's input cannot be trusted.
                    Some("tool_use") if response["stop_reason"] == "tool_use" => {
                        reply.calls.push(Call {
                            id: string(&block["id"]),
                            name: string(&block["name"]),
                            input: block["input"].clone(),
                        });
                    }
                    _ => {}
                }
            }
            reply.raw = json!({ "role": "assistant", "content": content });
        }
        Vendor::Google => {
            let content = &response["candidates"][0]["content"];
            let parts = content["parts"]
                .as_array()
                .ok_or("The AI provider sent no answer")?;
            for part in parts {
                if part["functionCall"].is_object() {
                    reply.calls.push(Call {
                        id: string(&part["functionCall"]["id"]),
                        name: string(&part["functionCall"]["name"]),
                        input: part["functionCall"]["args"].clone(),
                    });
                } else if part["thought"] != true {
                    reply.text.push_str(part["text"].as_str().unwrap_or(""));
                }
            }
            reply.raw = content.clone();
        }
    }
    Ok(reply)
}

fn tool_results(vendor: Vendor, results: Vec<(Call, Value)>) -> Vec<Value> {
    match vendor {
        Vendor::OpenAi | Vendor::Groq => results
            .into_iter()
            .map(|(call, result)| {
                json!({ "role": "tool", "tool_call_id": call.id, "content": result.to_string() })
            })
            .collect(),
        // All results of a turn belong in one message.
        Vendor::Anthropic => {
            let blocks: Vec<Value> = results
                .into_iter()
                .map(|(call, result)| {
                    json!({
                        "type": "tool_result",
                        "tool_use_id": call.id,
                        "is_error": result["success"] == false,
                        "content": result.to_string(),
                    })
                })
                .collect();
            vec![json!({ "role": "user", "content": blocks })]
        }
        Vendor::Google => {
            let parts: Vec<Value> = results
                .into_iter()
                .map(|(call, result)| {
                    let mut response = json!({ "name": call.name, "response": result });
                    if !call.id.is_empty() {
                        response["id"] = call.id.into();
                    }
                    json!({ "functionResponse": response })
                })
                .collect();
            vec![json!({ "role": "user", "parts": parts })]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str) -> Call {
        Call {
            id: id.into(),
            name: "searchTracks".into(),
            input: json!({ "query": "x" }),
        }
    }

    #[test]
    fn every_vendors_tool_call_is_understood_and_played_back_whole() {
        let openai = json!({ "choices": [{ "message": { "content": null, "tool_calls": [
            { "id": "1", "type": "function",
              "function": { "name": "searchTracks", "arguments": "{\"query\":\"x\"}" } }] } }] });
        let anthropic = json!({ "stop_reason": "tool_use", "content": [
            { "type": "thinking", "thinking": "", "signature": "s" },
            { "type": "text", "text": "Sure" },
            { "type": "tool_use", "id": "1", "name": "searchTracks", "input": { "query": "x" } }] });
        let google = json!({ "candidates": [{ "content": { "role": "model", "parts": [
            { "functionCall": { "id": "1", "name": "searchTracks", "args": { "query": "x" } },
              "thoughtSignature": "s" }] } }] });

        let reply = parse(Vendor::Groq, &openai).unwrap();
        assert_eq!(reply.calls, [call("1")]);
        assert_eq!(reply.raw["tool_calls"][0]["id"], "1");

        let reply = parse(Vendor::Anthropic, &anthropic).unwrap();
        assert_eq!(
            (reply.text.as_str(), &reply.calls[..]),
            ("Sure", &[call("1")][..])
        );
        assert_eq!(reply.raw["content"], anthropic["content"]);

        let reply = parse(Vendor::Google, &google).unwrap();
        assert_eq!(reply.calls, [call("1")]);
        assert_eq!(reply.raw["parts"][0]["thoughtSignature"], "s");
    }

    #[test]
    fn a_cut_off_call_is_not_run_and_a_refusal_is_an_error() {
        let cut = json!({ "stop_reason": "max_tokens", "content": [
            { "type": "tool_use", "id": "1", "name": "playTrack", "input": {} }] });
        assert!(parse(Vendor::Anthropic, &cut).unwrap().calls.is_empty());
        let refused = json!({ "stop_reason": "refusal", "content": [] });
        assert!(parse(Vendor::Anthropic, &refused).is_err());
    }

    #[test]
    fn results_of_one_turn_travel_together() {
        let results = || {
            vec![
                (call("1"), json!({})),
                (call("2"), json!({ "success": false })),
            ]
        };
        let sent = tool_results(Vendor::Anthropic, results());
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["content"][1]["is_error"], true);
        assert_eq!(tool_results(Vendor::OpenAi, results()).len(), 2);
    }
}
