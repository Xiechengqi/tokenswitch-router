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

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChatProtocol {
    #[default]
    Chat,
    Responses,
    Lite,
}
pub(super) const LITE_HEADER: &str = "x-openai-internal-codex-responses-lite";

pub(super) fn set_protocol(
    test: &mut PreparedConnectionTest,
    protocol: ChatProtocol,
    effort: Option<&str>,
    auto: bool,
) -> Result<(), AppError> {
    if protocol == ChatProtocol::Lite && !auto {
        return Err(AppError::BadRequest(
            "Responses Lite requires automatic image generation".into(),
        ));
    }
    if effort.is_some_and(|e| !matches!(e, "low" | "medium" | "high" | "xhigh" | "max")) {
        return Err(AppError::BadRequest("Invalid reasoning effort".into()));
    }
    let mut body: Value = serde_json::from_str(&test.echo_body)
        .map_err(|_| AppError::Internal("Invalid chat probe".into()))?;
    if protocol != ChatProtocol::Chat {
        test.path = "/v1/responses".into();
        body["input"] = body
            .as_object_mut()
            .and_then(|o| o.remove("messages"))
            .ok_or_else(|| AppError::Internal("Missing chat prompt".into()))?;
        body["store"] = json!(false);
        if let Some(effort) = effort {
            body["reasoning"] = json!({"effort":effort});
        }
    } else if let Some(effort) = effort {
        body["reasoning_effort"] = json!(effort);
    }
    test.echo_body = body.to_string();
    test.body = ConnectionTestBody::Json(test.echo_body.clone());
    Ok(())
}

/// Forward through the same signed Share route used by API callers. The UI
/// never receives an API key or a reusable capability URL.
pub(super) async fn download(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((share_id, id)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let actor = require_user_email(&state, &headers, "share:read").await?;
    let missing = || AppError::NotFound("Image unavailable or expired".into());
    let unavailable = || AppError::ServiceUnavailable("Image download unavailable".into());
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(missing());
    }
    let share = state
        .store
        .get_share_for_test(&share_id)
        .await?
        .ok_or_else(missing)?;
    state.store.ensure_not_blocked(&share_id, &actor).await?;
    if !share.can_test_connection(&actor)
        || !share.bindings.contains_key("codex")
        || !share_model_probe_app_enabled(&share, "codex")
    {
        return Err(missing());
    }
    let token = state
        .store
        .get_default_api_token(&actor)
        .await?
        .api_token
        .ok_or_else(unavailable)?;
    let mut resp = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(45))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?
        .get(format!(
            "http://{}/v1/images/files/chat-{id}",
            state.config.api_addr
        ))
        .header(
            header::HOST,
            format!("{}.{}", share.subdomain, state.config.tunnel_domain),
        )
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| unavailable())?;
    if resp.status() != StatusCode::OK {
        return Err(
            if resp.status().is_server_error() || resp.status() == StatusCode::TOO_MANY_REQUESTS {
                unavailable()
            } else {
                missing()
            },
        );
    }
    let (mime, ext) = match resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        Some("image/png") => ("image/png", "png"),
        Some("image/jpeg") => ("image/jpeg", "jpg"),
        Some("image/webp") => ("image/webp", "webp"),
        _ => return Err(missing()),
    };
    let mut data = Vec::new();
    while let Some(bytes) = resp.chunk().await.map_err(|_| unavailable())? {
        // Keep in sync with the Client's MAX_CODEX_IMAGE_BYTES limit.
        if data.len().saturating_add(bytes.len()) > 20 * 1024 * 1024 {
            return Err(unavailable());
        }
        data.extend_from_slice(&bytes);
    }
    if data.is_empty() {
        return Err(missing());
    }
    Ok((
        [
            (header::CONTENT_TYPE, mime.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}.{ext}\""),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        data,
    )
        .into_response())
}

fn verify(
    body: &[u8],
    chat: Option<ChatProtocol>,
    preview: bool,
) -> Result<(Value, Option<String>), &'static str> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Invalid image JSON")?;
    if !v["error"].is_null() {
        return Err("Image response contains an error");
    }
    let data = if matches!(chat, Some(ChatProtocol::Lite | ChatProtocol::Responses)) {
        if v["status"] != "completed" {
            return Err("Incomplete Responses image");
        }
        let mut images = v["output"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"] == "image_generation_call");
        let item = images
            .next()
            .filter(|item| item["status"] == "completed")
            .ok_or("Chat did not return a final image")?;
        if images.next().is_some() {
            return Err("Unexpected multiple images");
        }
        item["result"].as_str().ok_or("Missing final image")?
    } else if chat.is_some() {
        if v.pointer("/choices/0/message/images")
            .and_then(Value::as_array)
            .is_some_and(|images| images.len() != 1)
        {
            return Err("Unexpected image count");
        }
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
    chat: Option<ChatProtocol>,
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
        verify(chat(TEST_IMAGE).as_bytes(), Some(ChatProtocol::Chat), true)
            .unwrap()
            .1
            .is_some()
    );
    assert!(
        verify(
            chat(&TEST_IMAGE[..50]).as_bytes(),
            Some(ChatProtocol::Chat),
            true
        )
        .is_err()
    );
    assert!(
        verify(
            br#"{"choices":[{"message":{"content":"ok"}}]}"#,
            Some(ChatProtocol::Chat),
            true
        )
        .is_err()
    );
    assert!(verify(br#"{"data":[{"b64_json":"aGVsbG8="}]}"#, None, true).is_err());
    let image = json!({"data":[{"b64_json":TEST_IMAGE.split_once(',').unwrap().1}]});
    let (summary, thumbnail) = verify(image.to_string().as_bytes(), None, false).unwrap();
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
    let (body, thumbnail) = read(response(image.clone().into()), None, true).await;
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
    let (body, thumbnail) = read(response(reqwest::Body::wrap_stream(chunks)), None, true).await;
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

#[test]
fn codex_image_protocol_test_checks_lite_and_verifies_only_completed_outputs() {
    let base = || {
        PreparedConnectionTest {
        method:"POST".into(),path:"/v1/chat/completions".into(),
        echo_body:json!({"model":"gpt-6.3-astra","messages":[{"role":"user","content":"draw"}],"stream":false}).to_string(),
        body:ConnectionTestBody::Json(String::new()),response_mode:ProbeResponseMode::ImageJson,expected_output_limit:None,
    }
    };
    for protocol in [
        ChatProtocol::Lite,
        ChatProtocol::Responses,
        ChatProtocol::Chat,
    ] {
        let mut request = base();
        set_protocol(&mut request, protocol, Some("medium"), true).unwrap();
        let ConnectionTestBody::Json(body) = request.body else {
            panic!("expected json")
        };
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body, request.echo_body);
        assert!(v.get("tools").is_none() && v.get("max_tool_calls").is_none());
        assert_eq!(v["model"], "gpt-6.3-astra");
        if protocol == ChatProtocol::Chat {
            assert_eq!(v["reasoning_effort"], "medium");
        } else {
            assert_eq!(request.path, "/v1/responses");
            assert_eq!(v["input"][0]["role"], "user");
            assert!(v.get("messages").is_none());
            assert_eq!(v["reasoning"]["effort"], "medium");
        }
    }
    assert!(set_protocol(&mut base(), ChatProtocol::Lite, None, false).is_err());
    assert!(set_protocol(&mut base(), ChatProtocol::Responses, Some("unknown"), true).is_err());
    let png = TEST_IMAGE.split_once(',').unwrap().1;
    let mut value = json!({"status":"completed","output":[{"type":"image_generation_call","status":"completed","result":png}]});
    assert!(verify(value.to_string().as_bytes(), Some(ChatProtocol::Chat), true).is_err());
    let (metadata, thumbnail) =
        verify(value.to_string().as_bytes(), Some(ChatProtocol::Lite), true).unwrap();
    assert_eq!(metadata["width"], 1);
    assert!(thumbnail.is_some() && !metadata.to_string().contains(png));
    for field in ["/status", "/output/0/status", "/output/0/result"] {
        let mut broken = value.clone();
        *broken.pointer_mut(field).unwrap() = json!("incomplete");
        assert!(
            verify(
                broken.to_string().as_bytes(),
                Some(ChatProtocol::Responses),
                true
            )
            .is_err()
        );
    }
    value["output"] = json!([value["output"][0], value["output"][0]]);
    assert!(verify(value.to_string().as_bytes(), Some(ChatProtocol::Lite), true).is_err());
}

#[test]
fn codex_image_summary_accepts_scoped_bridge_delivery_and_preserves_old_wire() {
    let mut summary = crate::models::ImageSummary {
        entry: "chat".into(),
        transport: "ws".into(),
        trigger: "auto".into(),
        action: "generate".into(),
        status: "completed".into(),
        ..Default::default()
    };
    let old = serde_json::to_value(&summary).unwrap();
    for name in [
        "executionMode",
        "chatProtocol",
        "conversationModel",
        "reasoningEffort",
        "downloadAvailable",
    ] {
        assert!(old.get(name).is_none());
    }
    summary.chat_protocol = Some("lite".into());
    summary.conversation_model = Some("gpt-6.3-astra".into());
    summary.driver_model = Some("gpt-6.2-sol".into());
    summary.reasoning_effort = Some("medium".into());
    summary.execution_mode = Some("bridge".into());
    summary.download_available = Some(true);
    assert!(summary.valid());
    let wire = serde_json::to_value(&summary).unwrap();
    assert_eq!(wire["downloadAvailable"], true);
    assert_eq!(wire["chatProtocol"], "lite");
    summary.status = "unused".into();
    assert!(!summary.valid());
    summary.download_available = None;
    summary.execution_mode = Some("bad".into());
    assert!(!summary.valid());
}
