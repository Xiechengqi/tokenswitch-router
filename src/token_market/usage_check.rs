//! Independent estimates only. Neither the meter nor settlement reads these rows.
use super::*;
use crate::store::AppStore;
use delivery::weigh;
use scheduler::Attempt;

mod notices;
mod output;
mod rolling;
pub(crate) use notices::copy;
pub(crate) use output::Output;
pub(crate) use rolling::{Burns, public, real, refresh};

/// A row as `refresh` leaves it: `burn` times the fair cost with a finding, or
/// `None` once it has ended.
#[cfg(test)]
pub(crate) fn test_finding(
    c: &Connection,
    market: &str,
    seller: &str,
    source: &str,
    model: &str,
    burn: Option<f64>,
) {
    let listed = if market == "token" { model } else { "" };
    c.execute(
        "INSERT OR REPLACE INTO usage_comparisons(market,seller,source,model,listed_model,input_high,output_high,
            episode,checked_ms,burn,charged,fair)
         VALUES(?1,?2,?3,?4,?5,?6,0,?7,0,?8,?9,1)",
        params![market, seller, source, model, listed, burn.is_some(), burn.map(|_| Uuid::new_v4().to_string()), burn, burn.unwrap_or(1.)],
    )
    .unwrap();
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Input {
    count: u64,
    off: bool,
    pdf: bool,
}

impl Input {
    pub(crate) fn new(doc: &Value) -> Self {
        Self::for_order(doc, None)
    }

    /// A Share request, unless it carries an inline PDF: base64 length says
    /// nothing about the Tokens a seller reports for its pages.
    pub(crate) fn for_share(doc: &Value) -> Option<Self> {
        (!inline_pdf(doc)).then(|| Self::new(doc))
    }

    pub(super) fn for_order(doc: &Value, pdf_estimate: Option<u64>) -> Self {
        let off = doc["thinking"]["type"] == "disabled"
            || doc["thinking"] == false
            || doc["enable_thinking"] == false
            || doc["reasoning"]["enabled"] == false
            || doc["reasoning"]["effort"] == "none"
            || doc["reasoning_effort"] == "none"
            || doc["generationConfig"]["thinkingConfig"]["thinkingBudget"] == 0
            || doc["generation_config"]["thinking_config"]["thinking_budget"] == 0;
        Self {
            count: pdf_estimate.unwrap_or_else(|| request::weigh_all(doc, true).div_ceil(4)),
            off,
            pdf: pdf_estimate.is_some(),
        }
    }

    pub(crate) fn for_model(
        mut self,
        store: &AppStore,
        share: &str,
        installation: &str,
        model: &str,
    ) -> Self {
        self.off |= store.catalogs.no_thinking(share, installation, model);
        self
    }

    pub(super) fn record_order(
        self,
        c: &Connection,
        a: &Attempt,
        obs: &delivery::Observer,
        ts: i64,
    ) -> Result<()> {
        if a.offer.search.is_some() && obs.search.value() > 0 {
            return Ok(());
        }
        // PDF input is too uncertain for seller comparisons. Keep just the
        // receipt's counts on this attempt, outside usage_observations.
        if self.pdf {
            c.execute(
                "UPDATE token_market_attempts SET decision_json=json_set(decision_json,
                 '$.pdfEstimate',json_object('input',?2,'output',?3,'thinkingOff',?4)) WHERE id=?1",
                params![a.id, self.count, obs.visible(), self.off],
            )?;
            return Ok(());
        }
        // A Router-metered attempt has no independent seller report to compare.
        c.execute(
            "INSERT OR IGNORE INTO usage_observations
            SELECT 'token',o.id,o.share_id,?2,o.buyer,o.seller,?3,?4,?5,?6,?7
            FROM token_market_orders o JOIN token_market_attempts a ON a.id=o.attempt_id
            WHERE o.id=?1 AND NOT coalesce(a.permit_source->>'metered',0)",
            params![
                a.order,
                a.offer.binding.installation,
                obs.model,
                self.count,
                obs.visible(),
                self.off,
                ts
            ],
        )?;
        Ok(())
    }
}

fn inline_pdf(doc: &Value) -> bool {
    match doc {
        Value::Array(a) => a.iter().any(inline_pdf),
        Value::Object(o) => {
            ["media_type", "mimeType", "mime_type"]
                .iter()
                .any(|key| doc[*key] == "application/pdf")
                && doc["data"].is_string()
                || doc["file_data"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("data:application/pdf"))
                || o.values().any(inline_pdf)
        }
        _ => false,
    }
}

#[derive(Debug)]
pub(crate) struct ShareCount {
    pub conn: std::sync::Arc<crate::database_lock::DatabaseLock>,
    pub id: String,
    pub share: String,
    pub installation: String,
    pub buyer: String,
    pub input: tokio::task::JoinHandle<Option<Input>>,
}

impl ShareCount {
    // The Client's log can arrive first, last or again with a newer revision.
    // Store the independent side once. Join the current log only when reading.
    pub(crate) fn finish(self, output: u64) {
        let ts = now();
        crate::shutdown::spawn(async move {
            let Ok(Some(input)) = self.input.await else {
                return;
            };
            let c = self.conn.lock().await;
            if let Err(error) = c.execute(
                "INSERT OR IGNORE INTO usage_observations
                SELECT 'share',?1,s.share_id,s.installation_id,?4,u.id,NULL,?5,?6,?7,?8
                FROM shares s JOIN users u ON u.email_normalized=lower(s.owner_email)
                WHERE s.share_id=?2 AND s.installation_id=?3 AND u.id<>?4",
                params![
                    self.id,
                    self.share,
                    self.installation,
                    self.buyer,
                    input.count,
                    output,
                    input.off,
                    ts
                ],
            ) {
                tracing::warn!(%error,"Share comparison unavailable");
            }
        });
    }
}

pub(super) fn summary(item: &Value) -> u64 {
    if item["type"] != "reasoning" {
        return 0;
    }
    item["summary"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["text"].as_str())
        .map(weigh)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_stream::{ProxyStreamDetector, ProxyStreamProtocol};

    #[test]
    fn text_examples_are_within_forty_percent() {
        // Synthetic plain strings, not captured requests. Reference counts
        // from cl100k_base token boundaries, excluding API framing:
        // 你|好, Hello|,| world|!, print|("|hello| world|").
        for (s, tokens) in [
            ("你好", 2),
            ("Hello, world!", 4),
            ("print(\"hello world\")", 5),
        ] {
            let count = Input::new(&json!(s)).count;
            assert!(count.abs_diff(tokens) * 10 <= tokens * 4);
        }
        assert_eq!(Input::new(&json!("abcd你カ한🦀")).count, 5);
        for doc in [
            json!({"thinking":{"type":"disabled"}}),
            json!({"enable_thinking":false}),
            json!({"reasoning":{"effort":"none"}}),
            json!({"reasoning_effort":"none"}),
            json!({"generationConfig":{"thinkingConfig":{"thinkingBudget":0}}}),
        ] {
            assert!(Input::new(&doc).off);
        }
        assert!(!Input::new(&json!({"thinking":{"display":"omitted"}})).off);
    }

    #[test]
    fn image_payloads_and_opaque_signatures_are_not_prompt_text() {
        let count = |n| {
            let data = "A".repeat(n);
            let url = format!("data:image/jpeg;base64,{data}");
            Input::new(&json!([
                {"type":"input_image","image_url":url},
                {"image_url":{"url":url}},
                {"source":{"type":"base64","media_type":"image/png","data":data}},
                {"inlineData":{"mimeType":"image/webp","data":data}},
                {"signature":data,"encrypted_content":data,"thoughtSignature":data}
            ]))
            .count
        };
        assert_eq!(count(4), count(200_000));
        assert!((6400..6500).contains(&count(4)));
    }

    #[test]
    fn share_requests_with_an_inline_pdf_are_not_compared() {
        let url = "data:application/pdf;base64,JVBERi0=";
        let source = json!({"type":"base64","media_type":"application/pdf","data":"JVBERi0="});
        for doc in [
            json!({"messages":[{"content":[{"type":"document","source":source}]}]}),
            json!({"messages":[{"content":[{"type":"tool_result","content":[{"type":"document","source":source}]}]}]}),
            json!({"input":[{"content":[{"type":"input_file","file_data":url}]}]}),
            json!({"messages":[{"content":[{"type":"file","file":{"file_data":url}}]}]}),
            json!({"contents":[{"parts":[{"inlineData":{"mimeType":"application/pdf","data":"JVBERi0="}}]}]}),
            json!({"contents":[{"parts":[{"inline_data":{"mime_type":"application/pdf","data":"JVBERi0="}}]}]}),
        ] {
            assert!(Input::for_share(&doc).is_none(), "{doc}");
        }
        for doc in [
            json!({"input":"read application/pdf"}),
            json!({"messages":[{"content":[{"source":{"media_type":"image/png","data":"AAAA"}}]}]}),
            json!({"input":[{"content":[{"type":"input_file","file_data":"data:text/plain;base64,QQ=="}]}]}),
        ] {
            assert_eq!(
                Input::for_share(&doc).unwrap().count,
                Input::new(&doc).count
            );
        }
    }

    #[test]
    fn fragmented_documents_count_only_visible_values_and_keep_constant_space() {
        for (body, n) in [
            (
                r#"{"choices":[{"message":{"content":"abcd","reasoning_content":"\u4f60\ud83d\ude42","tool_calls":[{"function":{"arguments":"1234"}}]}}],"usage":{"completion_tokens":999}}"#,
                4,
            ),
            (
                r#"{"content":[{"type":"thinking","thinking":"你","signature":"ignore"},{"text":"abcd"},{"input":{"arg":"value"}}]}"#,
                4,
            ),
            (
                r#"{"candidates":[{"content":{"parts":[{"text":"abcd"},{"thought":true,"text":"前"},{"functionCall":{"args":{"a":"123"}}}]}}]}"#,
                3,
            ),
            (
                r#"{"output":[{"summary":[{"text":"abcd"}],"encrypted_content":"ignore"},{"arguments":"1234"},{"content":[{"text":"あ한"}]}],"metadata":{"text":"ignore"}}"#,
                4,
            ),
        ] {
            for width in [1, 2, 11, body.len()] {
                let mut output = Output::default();
                for part in body.as_bytes().chunks(width) {
                    output.push(part);
                }
                assert_eq!(output.tokens(), n, "{body}");
            }
        }
        let mut output = Output::default();
        output.push(b"{\"content\":\"");
        let capacity = output.document_capacity();
        for _ in 0..1024 {
            output.push(&[b'a'; 1024]);
        }
        output.push(b"\"}");
        assert_eq!(output.tokens(), 262_144);
        assert_eq!(output.document_capacity(), capacity);
    }

    #[test]
    fn sse_split_utf8_and_terminal_echo_count_once() {
        use ProxyStreamProtocol::*;
        let events = [
            json!({"type":"response.output_text.delta","delta":"你好"}),
            json!({"type":"response.reasoning_summary_text.delta","delta":"abcd"}),
            json!({"type":"response.function_call_arguments.delta","delta":"1234"}),
            json!({"type":"response.completed","response":{"status":"completed","output":[
                {"type":"message","content":[{"text":"你好"}]},
                {"type":"reasoning","summary":[{"text":"abcd"}]},
                {"type":"function_call","arguments":"1234"}
            ]}}),
        ];
        let mut parser = ProxyStreamDetector::new(OpenAiResponses);
        parser.usage = Some(Output::default());
        for event in events {
            for byte in format!("data: {event}\r\n\r\n").bytes() {
                parser.push(&bytes::Bytes::from(vec![byte])).unwrap();
            }
        }
        assert_eq!(parser.usage.unwrap().tokens(), 4);
        let mut out = Output::default();
        out.event(&json!({"choices":[{"delta":{"content":"abcd","reasoning_content":"字","tool_calls":[{"function":{"arguments":"abcd"}}]}}]}),None);
        out.event(
            &json!({"type":"content_block_delta","delta":{"partial_json":"abcd"}}),
            None,
        );
        out.event(
            &json!({"candidates":[{"content":{"parts":[{"text":"文"}]}}]}),
            None,
        );
        assert_eq!(out.tokens(), 5);
    }

    #[test]
    fn full_reasoning_summary_does_not_change_metered_or_stop_output() {
        let mut obs = delivery::Observer::default();
        let v = json!({"status":"completed","output":[{"type":"reasoning","summary":[{"text":"摘要"}]},
            {"type":"message","content":[{"text":"abcd"}]}]});
        assert!(obs.document(v.to_string().as_bytes()));
        assert_eq!(obs.visible(), 3);
        assert_eq!(obs.output_estimate(), 1);
    }
}
