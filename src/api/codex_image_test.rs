//! Only use the bound Share transport. These calls participate in regular
//! authorization, metering and request history, independently of text health.
use super::*;
use crate::models::CODEX_IMAGE_TEST_MODEL;
use serde_json::{Value, json};

const TEST_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

pub(super) fn prepare(
    share: &ShareForTest,
    app: &str,
    operation: &str,
) -> Result<PreparedConnectionTest, AppError> {
    let policy = share
        .app_providers
        .bound_codex_image_policy(&share.bindings)
        .filter(|_| app == "codex")
        .ok_or_else(|| {
            AppError::Conflict(
                "The bound Codex image policy is unavailable. Sync the client first.".into(),
            )
        })?;
    let chat = operation.starts_with("codex_chat");
    let edit = operation == "codex_image_edit";
    let auto = operation == "codex_chat_auto";
    if !(match operation {
        "codex_image_edit" | "codex_image_generation" => {
            matches!(policy.api.as_str(), "images" | "images-bridge")
        }
        "codex_chat_image" => matches!(policy.chat.as_str(), "explicit" | "auto"),
        "codex_chat_auto" => policy.chat == "auto",
        _ => false,
    }) {
        return Err(AppError::Forbidden(
            "Image operation disabled on the bound provider".into(),
        ));
    }
    let prompt = "Generate one image of a blue circle on a white background using the image generation tool.";
    let (path, mut body) = if chat {
        let model = share_model_probe_for_app(share, app)
            .filter(|p| p.api_type == "openai" && !p.requested_model.is_empty())
            .ok_or_else(|| AppError::Conflict("Missing Codex model probe".into()))?;
        let mut body = json!({"model":model.requested_model,"messages":[{"role":"user","content":prompt}],"stream":false});
        if !auto {
            body["tools"] = json!([{"type":"image_generation","model":CODEX_IMAGE_TEST_MODEL,"action":"generate","quality":"medium","size":"1024x1024","output_format":"png"}]);
            body["max_tool_calls"] = json!(1);
            body["tool_choice"] = json!({"type":"image_generation"});
        }
        ("/v1/chat/completions", body)
    } else {
        let mut body = json!({"model":CODEX_IMAGE_TEST_MODEL,"prompt":prompt,"quality":"medium","size":"1024x1024","n":1,"stream":false,"output_format":"png"});
        if edit {
            body["prompt"] = json!("Replace this pixel with a blue circle on white.");
            body["image"] = json!(TEST_IMAGE);
        }
        (
            if edit {
                "/v1/images/edits"
            } else {
                "/v1/images/generations"
            },
            body,
        )
    };
    let bytes = body.to_string();
    if edit {
        body["image"] = json!("[test.png]");
    }
    Ok(PreparedConnectionTest {
        method: "POST".into(),
        path: path.into(),
        body: ConnectionTestBody::Json(bytes),
        echo_body: body.to_string(),
        response_mode: ProbeResponseMode::ImageJson,
        expected_output_limit: None,
    })
}

fn verify(body: &[u8], chat: bool) -> Result<Value, &'static str> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Invalid image JSON")?;
    if !v["error"].is_null() {
        return Err("Image response contains an error");
    }
    let data = if chat {
        v.pointer("/choices/0/message/images/0/image_url/url")
            .and_then(Value::as_str)
            .and_then(|uri| uri.strip_prefix("data:image/"))
            .and_then(|s| s.split_once(";base64,"))
            .map(|(_, b)| b)
            .ok_or("Chat did not return a final image")?
    } else {
        v.pointer("/data/0/b64_json")
            .and_then(Value::as_str)
            .ok_or("Missing final image")?
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| "Invalid image encoding")?;
    let decoded =
        crate::proxy::image_previews::decode(&bytes).ok_or("Invalid or incomplete image")?;
    Ok(json!({"width":decoded.width(),"height":decoded.height(),"bytes":bytes.len()}))
}

pub(super) async fn read(resp: reqwest::Response, chat: bool) -> ProbeBodyRead {
    if !resp.status().is_success() {
        let status = resp.status();
        let mut body = read_probe_body(resp, ProbeResponseMode::ImageJson, None).await;
        // Upstream details can quote a prompt or a data URI. Keep only
        // machine-readable classification, including quota error scope.
        let parsed = serde_json::from_slice::<Value>(&body.preview).unwrap_or(Value::Null);
        let safe = |key: &str| {
            parsed.pointer(key).and_then(Value::as_str).filter(|s| {
                !s.is_empty()
                    && s.len() <= 96
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            })
        };
        let code = safe("/error/code").or_else(|| safe("/code"));
        body.preview = json!({"error":{"code":code,"scope":safe("/error/scope")}})
            .to_string()
            .into_bytes();
        body.error = Some(format!(
            "HTTP {status} · {}",
            code.unwrap_or("image_request_failed")
        ));
        body.total_bytes = body.preview.len();
        return body;
    }
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    let failure = |message: &str| ProbeBodyRead {
        preview: vec![],
        total_bytes: 0,
        terminal_event: None,
        error: Some(message.into()),
    };
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return failure("Image response interrupted");
        };
        if buf.len().saturating_add(chunk.len()) > TEST_IMAGE_JSON_PARSE_CAP {
            return failure("Image response exceeds validation limit");
        }
        buf.extend_from_slice(&chunk);
    }
    match tokio::task::spawn_blocking(move || verify(&buf, chat)).await {
        Ok(Ok(value)) => {
            let preview = value.to_string().into_bytes();
            ProbeBodyRead {
                total_bytes: preview.len(),
                preview,
                terminal_event: Some("image.completed".into()),
                error: None,
            }
        }
        Ok(Err(e)) => failure(e),
        Err(_) => failure("Image validation failed"),
    }
}
#[test]
fn codex_image_probe_requires_complete_decodable_image() {
    let chat = |url: &str| {
        json!({"choices":[{"message":{"images":[{"image_url":{"url":url}}]}}]}).to_string()
    };
    assert!(verify(chat(TEST_IMAGE).as_bytes(), true).is_ok());
    assert!(verify(chat(&TEST_IMAGE[..50]).as_bytes(), true).is_err());
    assert!(verify(br#"{"choices":[{"message":{"content":"ok"}}]}"#, true).is_err());
    assert!(verify(br#"{"data":[{"b64_json":"aGVsbG8="}]}"#, false).is_err());
    let image = json!({"data":[{"b64_json":TEST_IMAGE.split_once(',').unwrap().1}]});
    assert_eq!(
        verify(image.to_string().as_bytes(), false).unwrap()["height"],
        1
    );
}

#[test]
fn codex_image_tests_require_the_bound_enabled_policy_and_redact_edit_input() {
    let mut share = ShareForTest {
        free_access: false,
        contract_version: 1,
        subdomain: "img".into(),
        owner_email: "owner@example.com".into(),
        user_grants: Default::default(),
        bindings: std::collections::BTreeMap::from([("codex".into(), "x".into())]),
        support: Default::default(),
        app_runtimes: Default::default(),
        app_providers: Default::default(),
        grok_media_policy: Default::default(),
    };
    assert!(prepare(&share, "codex", "codex_image_generation").is_err());
    let displayed_model =
        |share: &ShareForTest| share.app_providers.codex_image_test_model(&share.bindings);
    assert_eq!(displayed_model(&share), None);
    let provider = serde_json::from_value(json!({
        "id":"x","name":"oauth","app":"codex","enabled":true,
        "codexImagePolicy":{"api":"images","chat":"disabled","driver":"gpt-6.2-sol"}
    }))
    .unwrap();
    share.app_providers.codex.push(provider);
    let model = displayed_model(&share).unwrap();
    let generation = prepare(&share, "codex", "codex_image_generation").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&generation.echo_body).unwrap()["model"],
        model
    );
    assert!(prepare(&share, "codex", "codex_chat_image").is_err());
    assert!(prepare(&share, "codex", "codex_chat_auto").is_err());
    assert!(prepare(&share, "claude", "codex_image_edit").is_err());
    let edit = prepare(&share, "codex", "codex_image_edit").unwrap();
    assert_eq!(edit.path, "/v1/images/edits");
    assert!(!edit.echo_body.contains("base64"));
    let ConnectionTestBody::Json(body) = edit.body else {
        panic!("expected JSON")
    };
    assert!(body.contains(TEST_IMAGE));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["model"],
        model
    );
    share.app_providers.codex[0].enabled = false;
    assert_eq!(displayed_model(&share), None);
    assert!(prepare(&share, "codex", "codex_image_edit").is_err());
}
