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
    chat_model: Option<&str>,
    expected_provider_id: Option<&str>,
) -> Result<PreparedConnectionTest, AppError> {
    if expected_provider_id
        .is_some_and(|id| share.bindings.get("codex").map(String::as_str) != Some(id))
    {
        return Err(AppError::Conflict(
            "The bound provider changed. Reopen the Share before testing.".into(),
        ));
    }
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
        let probe = share_model_probe_for_app(share, app)
            .filter(|p| p.api_type == "openai" && !p.wire_model.is_empty())
            .ok_or_else(|| AppError::Conflict("Missing Codex model probe".into()))?;
        // requested_model can include @low or #high. Neither the suffix nor
        // a health-check effort belongs in an automatic image request.
        let model = chat_model.unwrap_or(&probe.wire_model);
        if model.is_empty()
            || model.len() > 128
            || model.to_ascii_lowercase().starts_with("gpt-image-")
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(AppError::BadRequest("Invalid chat image model".into()));
        }
        let runtime = share
            .app_runtimes
            .codex
            .as_ref()
            .and_then(|p| p.model_policy.as_ref());
        let bound = share
            .app_providers
            .codex
            .iter()
            .find(|p| p.enabled && Some(&p.id) == share.bindings.get("codex"))
            .and_then(|p| p.model_policy.as_ref());
        for policy in [runtime, bound].into_iter().flatten() {
            let allowed = match policy {
                crate::models::ShareProviderModelPolicy::Single { upstream_model } => {
                    model == upstream_model
                }
                crate::models::ShareProviderModelPolicy::Passthrough { request_filter } => {
                    request_filter
                        .as_ref()
                        .is_none_or(|filter| filter.allows(model))
                }
            };
            if !allowed {
                return Err(AppError::Forbidden(
                    "The provider does not allow this chat model".into(),
                ));
            }
        }
        let mut body =
            json!({"model":model,"messages":[{"role":"user","content":prompt}],"stream":false});
        if !auto {
            body["tools"] = json!([{"type":"image_generation","model":CODEX_IMAGE_TEST_MODEL,"action":"generate","quality":"medium","size":"1024x1024","output_format":"png"}]);
            body["parallel_tool_calls"] = json!(false);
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

fn verify(body: &[u8], chat: bool, preview: bool) -> Result<(Value, Option<String>), &'static str> {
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
    let summary = json!({"width":decoded.width(),"height":decoded.height(),"bytes":bytes.len()});
    let thumbnail = if preview {
        crate::proxy::image_previews::jpeg_thumbnail(&decoded)
    } else {
        None
    };
    Ok((summary, thumbnail))
}

pub(super) async fn read(
    resp: reqwest::Response,
    chat: bool,
    preview: bool,
) -> (ProbeBodyRead, Option<String>) {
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
        return (body, None);
    }
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    let failure = |message: &str| {
        (
            ProbeBodyRead {
                preview: vec![],
                total_bytes: 0,
                terminal_event: None,
                error: Some(message.into()),
            },
            None,
        )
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
    match tokio::task::spawn_blocking(move || verify(&buf, chat, preview)).await {
        Ok(Ok((value, thumbnail))) => {
            let preview = value.to_string().into_bytes();
            (
                ProbeBodyRead {
                    total_bytes: preview.len(),
                    preview,
                    terminal_event: Some("image.completed".into()),
                    error: None,
                },
                thumbnail,
            )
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
    assert!(
        verify(chat(TEST_IMAGE).as_bytes(), true, true)
            .unwrap()
            .1
            .is_some()
    );
    assert!(verify(chat(&TEST_IMAGE[..50]).as_bytes(), true, true).is_err());
    assert!(verify(br#"{"choices":[{"message":{"content":"ok"}}]}"#, true, true).is_err());
    assert!(verify(br#"{"data":[{"b64_json":"aGVsbG8="}]}"#, false, true).is_err());
    let image = json!({"data":[{"b64_json":TEST_IMAGE.split_once(',').unwrap().1}]});
    let (summary, thumbnail) = verify(image.to_string().as_bytes(), false, false).unwrap();
    assert_eq!(summary["height"], 1);
    assert!(thumbnail.is_none());
}

#[tokio::test]
async fn codex_image_test_preview_requires_confirmation_and_a_complete_response() {
    let request: ShareConnectionTestRequest =
        serde_json::from_value(json!({"app":"codex","operation":"codex_image_generation"}))
            .unwrap();
    assert!(!request.image_preview);
    let png = TEST_IMAGE.split_once(',').unwrap().1;
    let image = json!({"data":[{"b64_json":png}]}).to_string();
    let response = |body: reqwest::Body| reqwest::Response::from(http::Response::new(body));
    let (body, thumbnail) = read(response(image.clone().into()), false, true).await;
    assert_eq!(body.terminal_event.as_deref(), Some("image.completed"));
    let summary = String::from_utf8(body.preview).unwrap();
    assert!(!summary.contains("base64") && !summary.contains(png));
    let jpeg = thumbnail.unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(jpeg.strip_prefix("data:image/jpeg;base64,").unwrap())
        .unwrap();
    assert!(bytes.len() <= 48 * 1024);
    assert_eq!(
        image::guess_format(&bytes).unwrap(),
        image::ImageFormat::Jpeg
    );
    let chunks = futures_util::stream::iter([
        Ok(image),
        Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)),
    ]);
    let (body, thumbnail) = read(response(reqwest::Body::wrap_stream(chunks)), false, true).await;
    assert_eq!(body.error.as_deref(), Some("Image response interrupted"));
    assert!(body.preview.is_empty() && thumbnail.is_none() && body.terminal_event.is_none());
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
    assert!(prepare(&share, "codex", "codex_image_generation", None, None).is_err());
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
    let generation = prepare(&share, "codex", "codex_image_generation", None, None).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&generation.echo_body).unwrap()["model"],
        model
    );
    assert!(prepare(&share, "codex", "codex_chat_image", None, None).is_err());
    assert!(prepare(&share, "codex", "codex_chat_auto", None, None).is_err());
    assert!(prepare(&share, "claude", "codex_image_edit", None, None).is_err());
    let edit = prepare(&share, "codex", "codex_image_edit", None, None).unwrap();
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
    share.app_providers.codex[0]
        .codex_image_policy
        .as_mut()
        .unwrap()
        .chat = "auto".into();
    share.app_runtimes.codex = Some(serde_json::from_value(json!({
        "kind":"oauth", "app":"codex",
        "modelPolicy":{"mode":"passthrough","requestFilter":{"mode":"denylist","models":["denied"]}},
        "modelProbe":{"apiType":"openai","requestedModel":"gpt-5.6-luna@low","wireModel":"gpt-5.6-luna",
            "path":"/v1/responses","method":"POST","body":{},"responseMode":"json","stream":false,"payloadRevision":2}
    })).unwrap());
    assert!(matches!(
        prepare(&share, "codex", "codex_chat_auto", None, Some("previous")),
        Err(AppError::Conflict(_))
    ));
    for operation in ["codex_chat_image", "codex_chat_auto"] {
        for (selected, expected) in [(None, "gpt-5.6-luna"), (Some("gpt-6.2-sol"), "gpt-6.2-sol")] {
            let request = prepare(&share, "codex", operation, selected, Some("x")).unwrap();
            let body: Value = serde_json::from_str(&request.echo_body).unwrap();
            assert_eq!(body["model"], expected);
            assert!(body.get("reasoning_effort").is_none());
            assert_eq!(body.get("tools").is_some(), operation == "codex_chat_image");
            assert!(body.get("max_tool_calls").is_none());
            if operation == "codex_chat_image" {
                assert_eq!(body["parallel_tool_calls"], false);
            }
        }
        for bad in [
            "gpt-5.6-luna@low",
            "gpt-5.6-luna#high",
            "denied",
            "gpt-image-2",
            "",
        ] {
            assert!(prepare(&share, "codex", operation, Some(bad), None).is_err());
        }
    }
    share.app_providers.codex[0].model_policy =
        Some(crate::models::ShareProviderModelPolicy::Single {
            upstream_model: "gpt-5.6-luna".into(),
        });
    assert!(
        prepare(
            &share,
            "codex",
            "codex_chat_auto",
            Some("gpt-6.2-sol"),
            None
        )
        .is_err()
    );
    share.app_providers.codex[0].enabled = false;
    assert_eq!(displayed_model(&share), None);
    assert!(prepare(&share, "codex", "codex_image_edit", None, None).is_err());
}
