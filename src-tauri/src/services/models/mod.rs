use crate::services::service_error::{ServiceError, ServiceErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub const MODEL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ERROR_BODY_CHARS: usize = 300;
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CALL_FILE_BYTES: usize = 1024 * 1024;
const MAX_CALLS_PER_RUN_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub model_type: String,
    #[serde(default)]
    pub context_limit: Option<u64>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub api_key_ref: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Registry {
    pub models: Vec<ModelEntry>,
    pub default_model: Option<String>,
}

impl Registry {
    pub fn load(app_data_dir: &Path) -> Self {
        let path = app_data_dir.join("settings.json");
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) => {
                tauri_plugin_log::log::warn!(
                    "Could not read user settings {}: {error}",
                    path.display()
                );
                return Self::default();
            }
        };
        let settings: Value = match serde_json::from_str(&contents) {
            Ok(settings) => settings,
            Err(error) => {
                tauri_plugin_log::log::warn!(
                    "Could not parse user settings {}: {error}",
                    path.display()
                );
                return Self::default();
            }
        };
        let Some(settings) = settings.as_object() else {
            tauri_plugin_log::log::warn!(
                "User settings {} must contain a JSON object",
                path.display()
            );
            return Self::default();
        };

        let models = match settings.get("models.registry").and_then(Value::as_str) {
            Some(raw) if raw.is_empty() => Vec::new(),
            Some(raw) => match serde_json::from_str::<Vec<ModelEntry>>(raw) {
                Ok(models) => {
                    let mut ids = HashSet::new();
                    if models.iter().all(|model| {
                        !model.id.trim().is_empty()
                            && matches!(model.model_type.as_str(), "api" | "local")
                            && ids.insert(model.id.as_str())
                    }) {
                        models
                    } else {
                        tauri_plugin_log::log::warn!(
                            "Model registry in {} contains an invalid entry",
                            path.display()
                        );
                        return Self::default();
                    }
                }
                Err(error) => {
                    tauri_plugin_log::log::warn!(
                        "Could not parse model registry in {}: {error}",
                        path.display()
                    );
                    return Self::default();
                }
            },
            None if settings.get("models.registry").is_none() => Vec::new(),
            None => {
                tauri_plugin_log::log::warn!(
                    "Model registry in {} must be a JSON string",
                    path.display()
                );
                return Self::default();
            }
        };
        let default_model = match settings.get("models.defaultModel") {
            None => None,
            Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
            Some(Value::String(_)) | Some(Value::Null) => None,
            Some(_) => {
                tauri_plugin_log::log::warn!(
                    "Default model in {} must be a string",
                    path.display()
                );
                return Self::default();
            }
        };

        Self {
            models,
            default_model,
        }
    }

    pub fn model(&self, id: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|model| model.id == id)
    }

    pub fn list(&self) -> Vec<Value> {
        self.models
            .iter()
            .map(|model| {
                let mut item = json!({
                    "id":model.id,
                    "default":self.default_model.as_deref() == Some(model.id.as_str())
                });
                if let Some(context_limit) = model.context_limit {
                    item["contextLimit"] = json!(context_limit);
                }
                item
            })
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelCompletion {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    pub usage: Usage,
    pub model: String,
    pub ms: u64,
}

pub trait SecretProvider: Send + Sync {
    fn get(&self, reference: &str) -> Result<String, String>;
}

pub struct KeyringSecretProvider;

impl SecretProvider for KeyringSecretProvider {
    fn get(&self, reference: &str) -> Result<String, String> {
        keyring::Entry::new("praide-ide", reference)
            .and_then(|entry| entry.get_password())
            .map_err(|error| error.to_string())
    }
}

#[derive(Default)]
pub struct ModelCallControl {
    cancelled: AtomicBool,
    active_agent: Mutex<Option<ureq::Agent>>,
}

impl ModelCallControl {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn install_agent(&self, agent: &ureq::Agent) -> Result<(), ServiceError> {
        let mut active = self
            .active_agent
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.is_cancelled() {
            agent.clone().shutdown();
            return Err(ServiceError::new(
                ServiceErrorCode::ModelUnavailable,
                "The run was cancelled",
            ));
        }
        *active = Some(agent.clone());
        Ok(())
    }

    fn clear_agent(&self) {
        self.active_agent
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(agent) = self
            .active_agent
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            agent.shutdown();
        }
    }
}

pub trait ModelClient: Send + Sync {
    fn complete(
        &self,
        entry: &ModelEntry,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        control: &ModelCallControl,
    ) -> Result<ProviderCompletion, ModelClientError>;

    fn complete_with_progress(
        &self,
        entry: &ModelEntry,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        control: &ModelCallControl,
        _on_progress: &mut dyn FnMut(&str),
    ) -> Result<ProviderCompletion, ModelClientError> {
        self.complete(entry, messages, max_tokens, temperature, stop, json_mode, control)
    }
}

#[derive(Debug)]
pub struct ModelClientError {
    error: ServiceError,
    safe_messages: Vec<ChatMessage>,
}

impl ModelClientError {
    fn from_messages(error: ServiceError, messages: &[ChatMessage], secret: Option<&str>) -> Self {
        Self {
            error,
            safe_messages: redact_messages(messages, secret),
        }
    }

    fn with_safe_messages(error: ServiceError, safe_messages: Vec<ChatMessage>) -> Self {
        Self {
            error,
            safe_messages,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCompletion {
    pub text: String,
    pub finish_reason: Option<String>,
    pub usage: Usage,
    pub safe_messages: Vec<ChatMessage>,
}

pub struct OpenAiCompatible {
    secrets: Arc<dyn SecretProvider>,
}

impl Default for OpenAiCompatible {
    fn default() -> Self {
        Self::new(Arc::new(KeyringSecretProvider))
    }
}

impl OpenAiCompatible {
    pub fn new(secrets: Arc<dyn SecretProvider>) -> Self {
        Self { secrets }
    }
}

impl ModelClient for OpenAiCompatible {
    fn complete(
        &self,
        entry: &ModelEntry,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        control: &ModelCallControl,
    ) -> Result<ProviderCompletion, ModelClientError> {
        self.complete_inner(entry, messages, max_tokens, temperature, stop, json_mode, control, None)
    }

    fn complete_with_progress(
        &self,
        entry: &ModelEntry,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        control: &ModelCallControl,
        on_progress: &mut dyn FnMut(&str),
    ) -> Result<ProviderCompletion, ModelClientError> {
        self.complete_inner(entry, messages, max_tokens, temperature, stop, json_mode, control, Some(on_progress))
    }
}

impl OpenAiCompatible {
    fn complete_inner(
        &self,
        entry: &ModelEntry,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        control: &ModelCallControl,
        mut on_progress: Option<&mut dyn FnMut(&str)>,
    ) -> Result<ProviderCompletion, ModelClientError> {
        let Some(base_url) = entry
            .base_url
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        else {
            return Err(ModelClientError::from_messages(
                ServiceError::new(
                    ServiceErrorCode::ModelUnavailable,
                    format!(
                        "model {} has no endpoint; register the server as an API model with a baseUrl",
                        entry.id
                    ),
                ),
                messages,
                None,
            ));
        };
        let endpoint = completion_endpoint(base_url).map_err(|_| {
            ModelClientError::from_messages(
                ServiceError::new(
                    ServiceErrorCode::ModelUnavailable,
                    format!("Model endpoint for {} is invalid", entry.id),
                ),
                messages,
                None,
            )
        })?;
        let host_port = endpoint_host_port(base_url);
        let api_key = if let Some(reference) = entry.api_key_ref.as_deref() {
            let key = self.secrets.get(reference).map_err(|_| {
                ModelClientError::from_messages(
                    ServiceError::new(
                        ServiceErrorCode::ModelUnavailable,
                        format!("Could not retrieve API credentials for model {}", entry.id),
                    ),
                    messages,
                    None,
                )
            })?;
            if key.is_empty() {
                return Err(ModelClientError::from_messages(
                    ServiceError::new(
                        ServiceErrorCode::ModelUnavailable,
                        format!("API credential for model {} is empty", entry.id),
                    ),
                    messages,
                    Some(&key),
                ));
            }
            Some(key)
        } else {
            None
        };
        let safe_messages = redact_messages(messages, api_key.as_deref());

        let model_name = entry.model_name.as_deref().unwrap_or(&entry.id);
        let mut body = json!({
            "model":model_name,
            "messages":messages
        });
        if on_progress.is_some() {
            body["stream"] = json!(true);
        }
        if let Some(max_tokens) = max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(temperature) = temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(stop) = stop {
            body["stop"] = stop;
        }
        if json_mode {
            body["response_format"] = json!({"type":"json_object"});
        }
        let body = serde_json::to_string(&body).map_err(|error| {
            ModelClientError::with_safe_messages(
                ServiceError::new(ServiceErrorCode::ModelError, error.to_string()),
                safe_messages.clone(),
            )
        })?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(MODEL_TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        control
            .install_agent(&agent)
            .map_err(|error| ModelClientError::with_safe_messages(error, safe_messages.clone()))?;
        let mut request = agent
            .post(&endpoint)
            .header("Content-Type", "application/json");
        if on_progress.is_some() {
            request = request.header("Accept", "text/event-stream");
        }
        if let Some(key) = api_key.as_deref() {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let response = request.send(body);
        let result = match response {
            Ok(response) => {
                let status = response.status();
                let mut body = response.into_body();
                let response_body = if status != 200 {
                    body.with_config()
                        .limit(MAX_RESPONSE_BYTES)
                        .read_to_string()
                        .map(|body| Err((status, body)))
                } else if let Some(on_progress) = on_progress.as_deref_mut() {
                    Ok(parse_streaming_completion(body.into_reader(), on_progress)
                        .map_err(|message| (status, message.to_owned())))
                } else {
                    body.with_config()
                        .limit(MAX_RESPONSE_BYTES)
                        .read_to_string()
                        .map(|body| parse_completion(&body).map_err(|message| (status, message.to_owned())))
                };
                match response_body {
                    Err(_) => Err(ModelClientError::with_safe_messages(
                        ServiceError::new(
                            ServiceErrorCode::ModelUnavailable,
                            format!("Could not reach model endpoint {host_port}"),
                        ),
                        safe_messages.clone(),
                    )),
                    Ok(Err((status, response_body))) => {
                        let redacted = redact_text(&response_body, api_key.as_deref());
                        let short = truncate_chars(&redacted, MAX_ERROR_BODY_CHARS);
                        Err(ModelClientError::with_safe_messages(
                            ServiceError::new(
                                ServiceErrorCode::ModelError,
                                format!("Model endpoint returned HTTP {status}: {short}"),
                            ),
                            safe_messages.clone(),
                        ))
                    }
                    Ok(Ok(mut completion)) => {
                        completion.text = redact_text(&completion.text, api_key.as_deref());
                        completion.safe_messages = safe_messages.clone();
                        Ok(completion)
                    }
                }
            }
            Err(_) => Err(ModelClientError::with_safe_messages(
                ServiceError::new(
                    ServiceErrorCode::ModelUnavailable,
                    format!("Could not reach model endpoint {host_port}"),
                ),
                safe_messages,
            )),
        };
        control.clear_agent();
        result
    }
}

fn completion_endpoint(base_url: &str) -> Result<String, ()> {
    let base = base_url.trim().trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) || base.contains(['?', '#'])
    {
        return Err(());
    }
    let authority = base
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or_default()
        .split(|character| matches!(character, '/' | '?' | '#'))
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(());
    }
    if base.ends_with("/chat/completions") {
        Ok(base.to_owned())
    } else {
        Ok(format!("{base}/chat/completions"))
    }
}

fn endpoint_host_port(base_url: &str) -> String {
    let base_url = base_url.trim();
    let authority = base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url)
        .split(|character| matches!(character, '/' | '?' | '#'))
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    if authority.starts_with('[') {
        if authority.contains("]:") {
            authority.to_owned()
        } else {
            format!(
                "{authority}:{}",
                if base_url
                    .split_once("://")
                    .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
                {
                    443
                } else {
                    80
                }
            )
        }
    } else if authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        authority.to_owned()
    } else {
        format!(
            "{authority}:{}",
            if base_url
                .split_once("://")
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
            {
                443
            } else {
                80
            }
        )
    }
}

fn parse_completion(body: &str) -> Result<ProviderCompletion, &'static str> {
    let response: Value = serde_json::from_str(body).map_err(|_| "response is not valid JSON")?;
    let choice = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or("response has no choices")?;
    let text = choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or("first choice has no text content")?;
    let usage = response.get("usage").unwrap_or(&Value::Null);
    Ok(ProviderCompletion {
        text: text.to_owned(),
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage: Usage {
            prompt_tokens: usage.get("prompt_tokens").and_then(Value::as_u64),
            completion_tokens: usage.get("completion_tokens").and_then(Value::as_u64),
        },
        safe_messages: Vec::new(),
    })
}

fn parse_streaming_completion(
    reader: impl Read,
    on_progress: &mut dyn FnMut(&str),
) -> Result<ProviderCompletion, &'static str> {
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    let mut data = String::new();
    let mut raw_body = String::new();
    let mut total_bytes = 0u64;
    let mut text = String::new();
    let mut progress_sent = false;
    let mut finish_reason = None;
    let mut usage = Usage {
        prompt_tokens: None,
        completion_tokens: None,
    };
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|_| "could not read streamed response")?;
        if read == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(read as u64);
        if total_bytes > MAX_RESPONSE_BYTES {
            return Err("streamed response exceeds the response limit");
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if data.is_empty() {
                continue;
            }
            if consume_stream_event(
                &data,
                &mut text,
                &mut finish_reason,
                &mut usage,
                &mut progress_sent,
                on_progress,
            )? {
                break;
            }
            data.clear();
        } else if let Some(value) = trimmed.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        } else if !trimmed.starts_with(':') {
            raw_body.push_str(&line);
        }
    }
    if text.is_empty() && !raw_body.trim().is_empty() {
        let completion = parse_completion(&raw_body)?;
        if let Some(progress) = json_string_field(&completion.text, "progress") {
            if !progress.trim().is_empty() {
                on_progress(&progress);
            }
        }
        return Ok(completion);
    }
    if text.is_empty() {
        return Err("streamed response has no text content");
    }
    Ok(ProviderCompletion {
        text,
        finish_reason,
        usage,
        safe_messages: Vec::new(),
    })
}

fn consume_stream_event(
    data: &str,
    text: &mut String,
    finish_reason: &mut Option<String>,
    usage: &mut Usage,
    progress_sent: &mut bool,
    on_progress: &mut dyn FnMut(&str),
) -> Result<bool, &'static str> {
    if data == "[DONE]" {
        return Ok(true);
    }
    let event: Value = serde_json::from_str(data).map_err(|_| "stream event is not valid JSON")?;
    let choice = event
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first());
    if let Some(delta) = choice
        .and_then(|choice| choice.get("delta"))
        .and_then(|delta| delta.get("content"))
        .and_then(Value::as_str)
    {
        text.push_str(delta);
        if !*progress_sent {
            if let Some(progress) = json_string_field(text, "progress") {
                if !progress.trim().is_empty() {
                    on_progress(&progress);
                    *progress_sent = true;
                }
            }
        }
    }
    if let Some(reason) = choice
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(Value::as_str)
    {
        *finish_reason = Some(reason.to_owned());
    }
    if let Some(event_usage) = event.get("usage") {
        usage.prompt_tokens = event_usage.get("prompt_tokens").and_then(Value::as_u64);
        usage.completion_tokens = event_usage
            .get("completion_tokens")
            .and_then(Value::as_u64);
    }
    Ok(false)
}

fn json_string_field(text: &str, field: &str) -> Option<String> {
    let marker = format!("\"{field}\"");
    let mut search_from = 0;
    while let Some(found) = text[search_from..].find(&marker) {
        let key_start = search_from + found;
        let mut cursor = key_start + marker.len();
        let bytes = text.as_bytes();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b':') {
            search_from = key_start + marker.len();
            continue;
        }
        cursor += 1;
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            return None;
        }
        let start = cursor;
        cursor += 1;
        let mut escaped = false;
        while let Some(byte) = bytes.get(cursor) {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                return serde_json::from_str(&text[start..=cursor]).ok();
            }
            cursor += 1;
        }
        return None;
    }
    None
}

fn redact_text(text: &str, secret: Option<&str>) -> String {
    let text = secret.filter(|secret| !secret.is_empty()).map_or_else(
        || text.to_owned(),
        |secret| text.replace(secret, "[REDACTED]"),
    );
    redact_key_like_strings(&text)
}

fn redact_messages(messages: &[ChatMessage], secret: Option<&str>) -> Vec<ChatMessage> {
    messages
        .iter()
        .map(|message| ChatMessage {
            role: message.role.clone(),
            content: match secret {
                Some(secret) => redact_text(&message.content, Some(secret)),
                None => redact_key_like_strings(&message.content),
            },
        })
        .collect()
}

fn redact_key_like_strings(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    let lowercase = text.to_ascii_lowercase();
    for (marker, prefix_len) in [
        ("bearer ", 7),
        ("sk-", 3),
        ("key-", 4),
        ("api_key=", 8),
        ("api-key=", 8),
    ] {
        let mut search_from = 0;
        while let Some(found) = lowercase[search_from..].find(marker) {
            let start = search_from + found;
            if start < cursor {
                search_from = start + prefix_len;
                continue;
            }
            output.push_str(&text[cursor..start]);
            output.push_str("[REDACTED]");
            let token_start = start + prefix_len;
            let token_end = text[token_start..]
                .find(|character: char| {
                    character.is_whitespace()
                        || matches!(character, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
                })
                .map_or(text.len(), |offset| token_start + offset);
            cursor = token_end;
            search_from = token_end;
        }
    }
    output.push_str(&text[cursor..]);
    output
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut result = text.chars().take(max_chars).collect::<String>();
    if text.chars().count() > max_chars {
        result.push_str("...");
    }
    result
}

pub struct ModelBroker {
    pub registry: Arc<Registry>,
    client: Arc<dyn ModelClient>,
    control: Arc<ModelCallControl>,
    run_directory: PathBuf,
    call_index: std::sync::atomic::AtomicU64,
    call_bytes: AtomicU64,
    serial: Mutex<()>,
}

impl ModelBroker {
    pub fn new(
        registry: Arc<Registry>,
        client: Arc<dyn ModelClient>,
        control: Arc<ModelCallControl>,
        run_directory: PathBuf,
    ) -> Self {
        Self {
            registry,
            client,
            control,
            run_directory,
            call_index: std::sync::atomic::AtomicU64::new(0),
            call_bytes: AtomicU64::new(0),
            serial: Mutex::new(()),
        }
    }

    pub fn list(&self) -> Vec<Value> {
        self.registry.list()
    }

    pub fn with_default_client(
        registry: Arc<Registry>,
        control: Arc<ModelCallControl>,
        run_directory: PathBuf,
    ) -> Self {
        Self::new(
            registry,
            Arc::new(OpenAiCompatible::default()),
            control,
            run_directory,
        )
    }

    pub fn complete(
        &self,
        model_id: Option<&str>,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
    ) -> Result<ModelCompletion, ServiceError> {
        self.complete_with_progress(model_id, messages, max_tokens, temperature, stop, json_mode, None)
    }

    pub fn complete_with_progress(
        &self,
        model_id: Option<&str>,
        messages: &[ChatMessage],
        max_tokens: Option<u64>,
        temperature: Option<f64>,
        stop: Option<Value>,
        json_mode: bool,
        mut on_progress: Option<&mut dyn FnMut(&str)>,
    ) -> Result<ModelCompletion, ServiceError> {
        validate_messages(messages)?;
        let model_id = match model_id {
            Some(id) => id,
            None => self
                .registry
                .default_model
                .as_deref()
                .ok_or_else(|| ServiceError::validation("no default model"))?,
        };
        let entry = self
            .registry
            .model(model_id)
            .ok_or_else(|| ServiceError::validation("model is not registered"))?;
        if let Some(context_limit) = entry.context_limit {
            let input_chars = messages
                .iter()
                .map(|message| message.content.chars().count() as u64)
                .sum::<u64>();
            let estimated_tokens = (input_chars / 3).saturating_add(max_tokens.unwrap_or(0));
            if estimated_tokens > context_limit {
                return Err(ServiceError::new(
                    ServiceErrorCode::ContextTooLarge,
                    format!(
                        "estimated context {estimated_tokens} exceeds model context limit {context_limit}"
                    ),
                ));
            }
        }
        let options = json!({
            "maxTokens":max_tokens,
            "temperature":temperature,
            "hasStop":stop.is_some(),
            "jsonMode":json_mode
        });
        let _serial = self
            .serial
            .lock()
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if self.control.is_cancelled() {
            return Err(ServiceError::new(
                ServiceErrorCode::ModelUnavailable,
                "The run was cancelled",
            ));
        }
        let started = Instant::now();
        let client_result = match on_progress.as_deref_mut() {
            Some(on_progress) => self.client.complete_with_progress(
                entry, messages, max_tokens, temperature, stop, json_mode, &self.control, on_progress,
            ),
            None => self.client.complete(
                entry, messages, max_tokens, temperature, stop, json_mode, &self.control,
            ),
        };
        let completion = match client_result {
            Ok(completion) => completion,
            Err(ModelClientError {
                error,
                safe_messages,
            }) => {
                let ms = started.elapsed().as_millis() as u64;
                let mut record = json!({
                    "ok":false,
                    "model":entry.id,
                    "options":options,
                    "error":{
                        "code":error.code,
                        "message":error.message
                    },
                    "ms":ms,
                    "messages":safe_messages
                });
                if let Some(model_name) = &entry.model_name {
                    record["modelName"] = json!(model_name);
                }
                self.write_call_file(record);
                return Err(error);
            }
        };
        let ms = started.elapsed().as_millis() as u64;
        let result = ModelCompletion {
            text: completion.text,
            finish_reason: completion.finish_reason,
            usage: completion.usage,
            model: entry.id.clone(),
            ms,
        };
        let record = json!({
            "ok":true,
            "model":entry.id,
            "options":options,
            "finishReason":result.finish_reason,
            "usage":result.usage,
            "ms":result.ms,
            "messages":completion.safe_messages,
            "text":result.text
        });
        self.write_call_file(record);
        Ok(result)
    }

    fn write_call_file(&self, mut record: Value) {
        let calls_dir = self.run_directory.join("calls");
        if let Err(error) = fs::create_dir_all(&calls_dir) {
            tauri_plugin_log::log::error!("Could not create model call directory: {error}");
            return;
        }
        let mut encoded = match serde_json::to_vec(&record) {
            Ok(encoded) => encoded,
            Err(error) => {
                tauri_plugin_log::log::error!("Could not encode model call record: {error}");
                return;
            }
        };
        if encoded.len() > MAX_CALL_FILE_BYTES {
            let message_count = record
                .get("messages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let mut content_budget = MAX_CALL_FILE_BYTES / (message_count + 2) / 12;
            while encoded.len() > MAX_CALL_FILE_BYTES {
                truncate_call_record_content(&mut record, content_budget);
                encoded = match serde_json::to_vec(&record) {
                    Ok(encoded) => encoded,
                    Err(error) => {
                        tauri_plugin_log::log::error!(
                            "Could not encode model call record: {error}"
                        );
                        return;
                    }
                };
                content_budget = content_budget.saturating_mul(3) / 4;
                if content_budget == 0 && encoded.len() > MAX_CALL_FILE_BYTES {
                    break;
                }
            }
        }
        if encoded.len() > MAX_CALL_FILE_BYTES {
            tauri_plugin_log::log::error!("Model call record exceeds its 1 MB file limit");
            return;
        }
        let used_bytes = self.call_bytes.load(Ordering::SeqCst);
        if used_bytes.saturating_add(encoded.len() as u64) > MAX_CALLS_PER_RUN_BYTES {
            tauri_plugin_log::log::warn!(
                "Model call records reached the 20 MB limit for this process in run {}",
                self.run_directory.display()
            );
            return;
        }

        let mut call_index = self.call_index.fetch_add(1, Ordering::SeqCst) + 1;
        loop {
            let path = calls_dir.join(format!("{call_index}.json"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let write_result = std::io::Write::write_all(&mut file, &encoded);
                    let written_bytes = match file.metadata() {
                        Ok(metadata) => metadata.len(),
                        Err(error) => {
                            tauri_plugin_log::log::error!(
                                "Could not inspect written model call file: {error}"
                            );
                            encoded.len() as u64
                        }
                    };
                    self.call_bytes.fetch_add(written_bytes, Ordering::SeqCst);
                    if let Err(error) = write_result {
                        tauri_plugin_log::log::error!("Could not write model call record: {error}");
                    }
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    call_index = self.call_index.fetch_add(1, Ordering::SeqCst) + 1;
                }
                Err(error) => {
                    tauri_plugin_log::log::error!("Could not write model call record: {error}");
                    return;
                }
            }
        }
    }
}

fn truncate_call_record_content(record: &mut Value, budget: usize) {
    if let Some(messages) = record.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(content) = message
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                message["content"] = json!(truncate_chars(&content, budget));
            }
        }
    }
    if let Some(text) = record
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        record["text"] = json!(truncate_chars(&text, budget));
    }
    if let Some(message) = record
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        record["error"]["message"] = json!(truncate_chars(&message, budget));
    }
}

fn validate_messages(messages: &[ChatMessage]) -> Result<(), ServiceError> {
    if messages.len() > 100 {
        return Err(ServiceError::validation(
            "messages must contain at most 100 items",
        ));
    }
    let char_count = messages
        .iter()
        .map(|message| message.content.chars().count())
        .sum::<usize>();
    if char_count > 1_000_000 {
        return Err(ServiceError::validation(
            "messages must contain at most 1,000,000 characters",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::Duration,
    };
    use tempfile::tempdir;

    struct TestSecrets(Option<String>);

    impl SecretProvider for TestSecrets {
        fn get(&self, _reference: &str) -> Result<String, String> {
            self.0.clone().ok_or_else(|| "missing".into())
        }
    }

    fn entry(base_url: String, key_ref: Option<&str>) -> ModelEntry {
        ModelEntry {
            id: "test-model".into(),
            model_type: "api".into(),
            context_limit: Some(4096),
            provider: Some("custom".into()),
            base_url: Some(base_url),
            model_name: Some("remote-name".into()),
            api_key_ref: key_ref.map(str::to_owned),
        }
    }

    #[test]
    fn reused_call_directory_keeps_prior_files_and_resets_the_process_allowance() {
        let directory = tempdir().unwrap();
        let calls = directory.path().join("calls");
        fs::create_dir_all(&calls).unwrap();
        let previous = vec![b'x'; MAX_CALLS_PER_RUN_BYTES as usize];
        fs::write(calls.join("1.json"), &previous).unwrap();

        for expected_index in [2, 3] {
            let broker = ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                directory.path().to_path_buf(),
            );
            broker.write_call_file(json!({"ok":true}));
            assert!(calls.join(format!("{expected_index}.json")).is_file());
        }
        assert_eq!(
            fs::metadata(calls.join("1.json")).unwrap().len(),
            MAX_CALLS_PER_RUN_BYTES
        );
    }

    fn read_request(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = Vec::new();
        let mut byte = [0; 1];
        while !request.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).is_err() {
                break;
            }
            request.push(byte[0]);
        }
        let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
        let content_length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or_default();
        let mut body = vec![0; content_length];
        let _ = stream.read_exact(&mut body);
        request.extend(body);
        String::from_utf8_lossy(&request).into_owned()
    }

    fn server(response: String) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            let _ = stream.write_all(response.as_bytes());
            request
        });
        (format!("http://{address}"), handle)
    }

    fn server_responses(responses: Vec<String>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_request(&mut stream);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://{address}"), handle)
    }

    fn ok_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn registry_loads_missing_and_corrupt_files_as_empty() {
        let directory = tempdir().unwrap();
        assert!(Registry::load(directory.path()).models.is_empty());
        fs::write(directory.path().join("settings.json"), "{").unwrap();
        assert!(Registry::load(directory.path()).models.is_empty());
        fs::write(
            directory.path().join("settings.json"),
            r#"{"models.registry":"not-json"}"#,
        )
        .unwrap();
        assert!(Registry::load(directory.path()).models.is_empty());
    }

    #[test]
    fn models_list_omits_urls_and_key_references() {
        let registry = Registry {
            models: vec![entry(
                "https://private.example/v1".into(),
                Some("model:private"),
            )],
            default_model: Some("test-model".into()),
        };
        let rendered = serde_json::to_string(&registry.list()).unwrap();
        assert!(rendered.contains("test-model"));
        assert!(rendered.contains("contextLimit"));
        assert!(rendered.contains("\"default\":true"));
        assert!(!rendered.contains("private.example"));
        assert!(!rendered.contains("model:private"));
    }

    #[test]
    fn loaded_registry_snapshot_is_unchanged_after_settings_are_edited() {
        let directory = tempdir().unwrap();
        let (old_url, old_server) = server(ok_response(
            r#"{"choices":[{"message":{"content":"old endpoint"},"finish_reason":"stop"}]}"#,
        ));
        let old_model = entry(old_url, None);
        fs::write(
            directory.path().join("settings.json"),
            serde_json::to_string(&json!({
                "models.registry":serde_json::to_string(&[old_model]).unwrap(),
                "models.defaultModel":"test-model"
            }))
            .unwrap(),
        )
        .unwrap();
        let snapshot = Arc::new(Registry::load(directory.path()));
        fs::write(
            directory.path().join("settings.json"),
            r#"{"models.registry":"[]","models.defaultModel":""}"#,
        )
        .unwrap();
        let broker = ModelBroker::with_default_client(
            snapshot,
            Arc::new(ModelCallControl::default()),
            directory.path().join("run"),
        );
        let result = broker
            .complete(
                None,
                &[ChatMessage {
                    role: MessageRole::User,
                    content: "test".into(),
                }],
                None,
                None,
                None,
                false,
            )
            .unwrap();
        assert_eq!(result.model, "test-model");
        assert!(old_server
            .join()
            .unwrap()
            .contains("\"model\":\"remote-name\""));
    }

    #[test]
    fn model_call_files_redact_keys_from_messages_and_response() {
        let key = "test-api-secret";
        let body = format!(
            r#"{{"choices":[{{"message":{{"content":"response {key}"}},"finish_reason":"stop"}}],"usage":{{}}}}"#
        );
        let (url, server_thread) = server(ok_response(&body));
        let registry = Arc::new(Registry {
            models: vec![entry(url, Some("model:test-model"))],
            default_model: Some("test-model".into()),
        });
        let directory = tempdir().unwrap();
        let broker = ModelBroker::new(
            registry,
            Arc::new(OpenAiCompatible::new(Arc::new(TestSecrets(Some(
                key.into(),
            ))))),
            Arc::new(ModelCallControl::default()),
            directory.path().join("run"),
        );
        let result = broker
            .complete(
                None,
                &[ChatMessage {
                    role: MessageRole::User,
                    content: format!("use {key}"),
                }],
                None,
                None,
                None,
                false,
            )
            .unwrap();
        let request = server_thread.join().unwrap();
        let call_file = fs::read_to_string(directory.path().join("run/calls/1.json")).unwrap();
        let record: Value = serde_json::from_str(&call_file).unwrap();
        assert!(request.contains(&format!("Bearer {key}")));
        assert!(!result.text.contains(key));
        assert!(!call_file.contains(key));
        assert!(call_file.contains("[REDACTED]"));
        assert_eq!(record["ok"], true);
        assert_eq!(record["model"], "test-model");
        assert_eq!(record["options"]["maxTokens"], Value::Null);
        assert_eq!(record["options"]["temperature"], Value::Null);
        assert_eq!(record["options"]["hasStop"], false);
        assert_eq!(record["options"]["jsonMode"], false);
        assert_eq!(record["finishReason"], "stop");
        assert_eq!(record["usage"], json!({}));
        assert!(record["ms"].is_u64());
        assert_eq!(record["messages"][0]["content"], "use [REDACTED]");
        assert_eq!(record["text"], "response [REDACTED]");
    }

    #[test]
    fn model_call_files_continue_numbering_when_a_run_is_reused() {
        let (url, server_thread) = server_responses(vec![
            ok_response(
                r#"{"choices":[{"message":{"content":"first response"},"finish_reason":"stop"}]}"#,
            ),
            ok_response(
                r#"{"choices":[{"message":{"content":"second response"},"finish_reason":"stop"}]}"#,
            ),
        ]);
        let directory = tempdir().unwrap();
        let run_directory = directory.path().join("run");
        let registry = || {
            Arc::new(Registry {
                models: vec![entry(url.clone(), None)],
                default_model: Some("test-model".into()),
            })
        };
        let messages = [ChatMessage {
            role: MessageRole::User,
            content: "test".into(),
        }];

        for expected in ["first response", "second response"] {
            let broker = ModelBroker::with_default_client(
                registry(),
                Arc::new(ModelCallControl::default()),
                run_directory.clone(),
            );
            assert_eq!(
                broker
                    .complete(None, &messages, None, None, None, false)
                    .unwrap()
                    .text,
                expected
            );
        }
        server_thread.join().unwrap();

        let calls = run_directory.join("calls");
        assert!(fs::read_to_string(calls.join("1.json"))
            .unwrap()
            .contains("first response"));
        assert!(fs::read_to_string(calls.join("2.json"))
            .unwrap()
            .contains("second response"));
    }

    #[test]
    fn http_400_writes_redacted_failure_call_record() {
        let key = "test-api-secret";
        let body = format!("rejected credential {key}");
        let response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (url, server_thread) = server(response);
        let registry = Arc::new(Registry {
            models: vec![entry(url, Some("model:test-model"))],
            default_model: Some("test-model".into()),
        });
        let directory = tempdir().unwrap();
        let broker = ModelBroker::new(
            registry,
            Arc::new(OpenAiCompatible::new(Arc::new(TestSecrets(Some(
                key.into(),
            ))))),
            Arc::new(ModelCallControl::default()),
            directory.path().join("run"),
        );
        let error = broker
            .complete(
                None,
                &[ChatMessage {
                    role: MessageRole::User,
                    content: format!("use {key}"),
                }],
                Some(48),
                Some(0.25),
                Some(json!(["stop"])),
                true,
            )
            .unwrap_err();
        let request = server_thread.join().unwrap();
        let call_file = fs::read_to_string(directory.path().join("run/calls/1.json")).unwrap();
        let record: Value = serde_json::from_str(&call_file).unwrap();
        assert_eq!(error.code, ServiceErrorCode::ModelError);
        assert!(error.message.contains("HTTP 400"));
        assert_eq!(record["ok"], false);
        assert_eq!(record["model"], "test-model");
        assert_eq!(record["modelName"], "remote-name");
        assert_eq!(record["options"]["maxTokens"], 48);
        assert_eq!(record["options"]["temperature"], 0.25);
        assert_eq!(record["options"]["hasStop"], true);
        assert_eq!(record["options"]["jsonMode"], true);
        assert_eq!(record["error"]["code"], "ModelError");
        assert!(record["error"]["message"]
            .as_str()
            .unwrap()
            .contains("HTTP 400"));
        assert!(record["ms"].is_u64());
        assert_eq!(record["messages"][0]["content"], "use [REDACTED]");
        assert!(!call_file.contains(key));
        assert!(request
            .to_ascii_lowercase()
            .contains(&format!("authorization: bearer {key}")));
    }

    #[test]
    fn refused_connection_writes_failure_call_record() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let key = "test-api-secret";
        let registry = Arc::new(Registry {
            models: vec![entry(format!("http://{address}"), Some("model:test-model"))],
            default_model: Some("test-model".into()),
        });
        let directory = tempdir().unwrap();
        let broker = ModelBroker::new(
            registry,
            Arc::new(OpenAiCompatible::new(Arc::new(TestSecrets(Some(
                key.into(),
            ))))),
            Arc::new(ModelCallControl::default()),
            directory.path().join("run"),
        );
        let error = broker
            .complete(
                None,
                &[ChatMessage {
                    role: MessageRole::User,
                    content: format!("use {key}"),
                }],
                None,
                None,
                None,
                false,
            )
            .unwrap_err();
        let call_file = fs::read_to_string(directory.path().join("run/calls/1.json")).unwrap();
        let record: Value = serde_json::from_str(&call_file).unwrap();
        assert_eq!(error.code, ServiceErrorCode::ModelUnavailable);
        assert_eq!(record["ok"], false);
        assert_eq!(record["error"]["code"], "ModelUnavailable");
        assert_eq!(record["messages"][0]["content"], "use [REDACTED]");
        assert!(!call_file.contains(key));
    }

    #[test]
    fn openai_compatible_parses_success_and_sends_bearer_only_with_key_reference() {
        let body = r#"{"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#;
        let (url, server_thread) = server(ok_response(body));
        let client = OpenAiCompatible::new(Arc::new(TestSecrets(Some("secret-value".into()))));
        let control = ModelCallControl::default();
        let result = client
            .complete(
                &entry(url, Some("model:test-model")),
                &[ChatMessage {
                    role: MessageRole::User,
                    content: "say hello".into(),
                }],
                Some(32),
                None,
                None,
                false,
                &control,
            )
            .unwrap();
        let request = server_thread.join().unwrap();
        assert_eq!(result.text, "hello");
        assert_eq!(result.finish_reason.as_deref(), Some("stop"));
        assert_eq!(result.usage.prompt_tokens, Some(12));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-value"));
        assert!(request.contains(r#""model":"remote-name""#));
        assert!(request.contains(r#""max_tokens":32"#));

        let (url, server_thread) = server(ok_response(body));
        client
            .complete(
                &entry(url, None),
                &[ChatMessage {
                    role: MessageRole::User,
                    content: "say hello".into(),
                }],
                None,
                None,
                None,
                false,
                &ModelCallControl::default(),
            )
            .unwrap();
        assert!(!server_thread
            .join()
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization:"));
    }

    #[test]
    fn refused_connection_reports_host_and_port_without_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = OpenAiCompatible::default()
            .complete(
                &entry(format!("http://{address}"), None),
                &[],
                None,
                None,
                None,
                false,
                &ModelCallControl::default(),
            )
            .unwrap_err();
        assert_eq!(error.error.code, ServiceErrorCode::ModelUnavailable);
        assert!(error.error.message.contains(&address.to_string()));
        assert!(!error.error.message.contains("Bearer"));
    }

    #[test]
    fn local_model_without_endpoint_returns_registration_guidance() {
        let error = OpenAiCompatible::default()
            .complete(
                &ModelEntry {
                    id: "local-model".into(),
                    model_type: "local".into(),
                    context_limit: Some(4096),
                    provider: None,
                    base_url: None,
                    model_name: None,
                    api_key_ref: None,
                },
                &[],
                None,
                None,
                None,
                false,
                &ModelCallControl::default(),
            )
            .unwrap_err();
        assert_eq!(error.error.code, ServiceErrorCode::ModelUnavailable);
        assert_eq!(
            error.error.message,
            "model local-model has no endpoint; register the server as an API model with a baseUrl"
        );
    }

    #[test]
    fn http_error_is_truncated_and_redacts_key_like_strings() {
        let secret = "secret-value";
        let response_body = format!("sk-secret-value echoed {secret} {}", "x".repeat(500));
        let response = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len()
        );
        let (url, server) = server(response);
        let error = OpenAiCompatible::new(Arc::new(TestSecrets(Some(secret.into()))))
            .complete(
                &entry(url, Some("model:test-model")),
                &[],
                None,
                None,
                None,
                false,
                &ModelCallControl::default(),
            )
            .unwrap_err();
        let request = server.join().unwrap();
        assert_eq!(error.error.code, ServiceErrorCode::ModelError);
        assert!(error.error.message.contains("HTTP 500"));
        assert!(!error.error.message.contains(secret));
        assert!(error.error.message.contains("[REDACTED]"));
        let body = error.error.message.split_once(": ").unwrap().1;
        assert!(body.chars().count() <= MAX_ERROR_BODY_CHARS + 3);
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-value"));
    }

    #[test]
    fn cancelling_model_call_shuts_down_slow_request_quickly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        let (closed_tx, closed_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            accepted_tx.send(()).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut probe = [0; 1];
            while Instant::now() < deadline {
                match stream.read(&mut probe) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            closed_tx.send(()).unwrap();
        });
        let control = Arc::new(ModelCallControl::default());
        let call_control = control.clone();
        let directory = tempdir().unwrap();
        let broker = Arc::new(ModelBroker::new(
            Arc::new(Registry {
                models: vec![entry(format!("http://{address}"), None)],
                default_model: Some("test-model".into()),
            }),
            Arc::new(OpenAiCompatible::default()),
            call_control,
            directory.path().join("run"),
        ));
        let call = thread::spawn(move || broker.complete(None, &[], None, None, None, false));
        accepted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        control.cancel();
        let error = call.join().unwrap().unwrap_err();
        assert_eq!(
            error,
            ServiceError::new(
                ServiceErrorCode::ModelUnavailable,
                format!("Could not reach model endpoint {address}")
            )
        );
        let call_file = fs::read_to_string(directory.path().join("run/calls/1.json")).unwrap();
        let record: Value = serde_json::from_str(&call_file).unwrap();
        assert_eq!(record["ok"], false);
        assert_eq!(record["error"]["message"], error.message);
        closed_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("client connection remained open after cancellation");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancellation took {:?}",
            started.elapsed()
        );
        server.join().unwrap();
    }
}
