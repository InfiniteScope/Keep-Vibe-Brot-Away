//! Provider 抽象:openai-compatible / google(gemini)/ anthropic(claude)
//! 全部走 SSE 流式,支持自定义 BaseURL。错误作为流内的 item 返回。

use crate::prelude::*;
use futures_util::{Stream, TryStreamExt, future::ready};
use std::pin::Pin;

pub type BoxTextStream = Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>;

records! {local pub struct ChatRequest {
    pub system: String, pub user: String, /// `None` = **不下发 max_tokens**,由 provider 用它自己的上限。
    /// 契约答案只有几百 token,任何手写的数字都只是在制造「到底够不够大」这种猜疑;
    /// 而写大了会撞上各家硬上限换来一个 400,写小了就是上一轮那种静默截断。
    pub max_output_tokens: Option<u32>,
} }

/// Anthropic 的 `/v1/messages` **强制要求** `max_tokens`,不给默认值就没法省略。
/// 取一个远高于任何契约答案、又不会超出各家上限的数。
const ANTHROPIC_REQUIRED_MAX: u32 = 8192;

fn google_request_body(req: &ChatRequest) -> Value {
    let limits = req.max_output_tokens.map(|n| json!({"maxOutputTokens":n})).unwrap_or_else(|| json!({}));
    json!({"contents":[{"role":"user","parts":[{"text":req.user}]}],
        "systemInstruction":{"parts":[{"text":req.system}]}, "generationConfig":limits})
}

fn request(
    client: &reqwest::Client, provider: &str, model: &str, base_url: Option<&str>, key: &str, req: &ChatRequest,
) -> reqwest::RequestBuilder {
    let base = |default| base_url.unwrap_or(default).trim_end_matches('/');
    let user = json!({"role":"user","content":req.user});
    match provider {
        "google" => {
            let host = base("https://generativelanguage.googleapis.com");
            let stream = client.post(format!("{host}/v1beta/models/{model}:streamGenerateContent?alt=sse"));
            stream.header("x-goog-api-key", key).json(&google_request_body(req))
        }
        "anthropic" => client
            .post(format!("{}/v1/messages", base("https://api.anthropic.com")))
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({"model":model,"stream":true,"system":req.system,
                "messages":[user], "max_tokens":req.max_output_tokens.unwrap_or(ANTHROPIC_REQUIRED_MAX)})),
        _ => {
            let host = base("https://api.openai.com/v1");
            let mut body = json!({"model":model,"stream":true,
                "messages":[{"role":"system","content":req.system},user]});
            when!(let Some(n) = req.max_output_tokens => body["max_tokens"] = json!(n));
            when!(host.to_ascii_lowercase().contains("deepseek") => body["thinking"] = json!({"type":"disabled"}));
            client.post(format!("{host}/chat/completions")).bearer_auth(key).json(&body)
        }
    }
}

pub async fn stream_chat(
    client: &reqwest::Client, provider: &str, model: &str, base_url: Option<&str>, key: &str, req: &ChatRequest,
) -> anyhow::Result<BoxTextStream> {
    let response = request(client, provider, model, base_url, key, req).timeout(Duration::from_secs(180)).send().await?;
    let status = response.status();
    if !status.is_success() {
        let (detail, base) = (response.text().await.unwrap_or_default().replace(key, "[redacted]"), base_url.unwrap_or("官方端点"));
        anyhow::bail!("{provider} 端点 {status}(model={model}, base={base})，{detail}");
    }
    let channel = provider.to_owned();
    Ok(Box::pin(sse_lines(response.bytes_stream()).and_then(move |line| ready(delta(&channel, &line)))))
}

fn delta(provider: &str, line: &str) -> anyhow::Result<String> {
    let payload = line.strip_prefix("data:").unwrap_or(line).trim();
    return_if!(matches!(payload, "" | "[DONE]" | "ping"), Ok(String::new()));
    let v: Value = serde_json::from_str(payload)?;
    anyhow::ensure!(v["error"].is_null(), "模型端点报告流式响应错误");
    Ok(match provider {
        "google" => {
            let parts = v.pointer("/candidates/0/content/parts").and_then(Value::as_array);
            parts.into_iter().flatten().filter_map(|part| part["text"].as_str()).collect()
        }
        "anthropic" => v["delta"]["text"].as_str().unwrap_or_default().into(),
        _ => v["choices"][0]["delta"]["content"].as_str().unwrap_or_default().into(),
    })
}

// Frame bytes before UTF-8 decoding. This also emits the last unterminated line.
fn sse_lines<S, B, E>(src: S) -> impl Stream<Item = anyhow::Result<String>> + Send
where
    S: Stream<Item = Result<B, E>> + Send + Unpin,
    B: AsRef<[u8]> + Send + Unpin,
    E: std::fmt::Display,
{
    use tokio_util::{
        codec::{FramedRead, LinesCodec},
        io::StreamReader,
    };
    let bytes = src.map_ok(std::io::Cursor::new).map_err(|e| std::io::Error::other(e.to_string()));
    let lines = FramedRead::new(StreamReader::new(bytes), LinesCodec::new_with_max_length(4 * 1024 * 1024));
    let data = |line: String| ready(Ok(line.trim().starts_with("data:").then(|| line.trim().to_owned())));
    lines.map_err(anyhow::Error::from).try_filter_map(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn all_three_adapters_can_read_loopback_streams_and_preserve_their_own_auth() {
        use axum::{
            Json, Router,
            http::{HeaderMap, Uri},
            routing::post,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        async fn reply(uri: Uri, headers: HeaderMap, Json(body): Json<Value>) -> String {
            let content = match uri.path() {
                "/chat/completions" => {
                    assert_eq!(headers["authorization"], "Bearer mock");
                    assert_eq!(body["messages"][0]["content"], "system");
                    assert!(body.get("max_tokens").is_none());
                    json!({"choices":[{"delta":{"content":"框架"}}]})
                }
                "/v1/messages" => {
                    assert_eq!(headers["x-api-key"], "mock");
                    assert_eq!(headers["anthropic-version"], "2023-06-01");
                    assert_eq!(body["max_tokens"], ANTHROPIC_REQUIRED_MAX);
                    assert_eq!(body["system"], "system");
                    json!({"delta":{"text":"框架"}})
                }
                "/v1beta/models/m:streamGenerateContent" => {
                    assert_eq!(headers["x-goog-api-key"], "mock");
                    assert_eq!(uri.query(), Some("alt=sse"));
                    assert_eq!(body["contents"][0]["parts"][0]["text"], "user");
                    json!({"candidates":[{"content":{"parts":[{"text":"框"},{"text":"架"}]}}]})
                }
                _ => panic!("unexpected route {uri}"),
            };
            format!(": keepalive\r\nevent: delta\r\ndata: {content}\r\n\r\ndata: [DONE]")
        }
        let app = Router::new().route("/{*path}", post(reply));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let req = ChatRequest { system: "system".into(), user: "user".into(), max_output_tokens: None };
        for provider in ["openai", "google", "anthropic"] {
            let body = stream_chat(&client, provider, "m", Some(&base), "mock", &req).await.unwrap().try_collect::<String>().await.unwrap();
            assert_eq!(body, "框架");
        }
        let deep = request(&client, "openai", "m", Some("https://deepseek.example.invalid/"), "mock", &req).build().unwrap();
        let body: Value = serde_json::from_slice(deep.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["thinking"]["type"], "disabled");
        server.abort();
    }

    #[tokio::test]
    async fn truncated_transport_is_never_reported_as_a_successful_short_reply() {
        let prefix = br#"data: {"choices":[{"delta":{"content":"partial"}}]}"#;
        let stream = futures_util::stream::iter([
            Ok([prefix.as_slice(), b"\n"].concat()),
            Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "test reset")),
        ]);
        let result = sse_lines(stream).and_then(|line| futures_util::future::ready(delta("openai", &line))).try_collect::<String>().await;
        assert!(result.is_err());
        assert!(delta("anthropic", r#"data: {"error":{"message":"bad"}}"#).is_err());
        assert!(delta("google", "data: {").is_err());
    }

    #[test]
    fn google_rest_body_uses_camel_case_output_limit() {
        let req = ChatRequest { system: "system".into(), user: "user".into(), max_output_tokens: Some(8) };
        let body = google_request_body(&req);
        assert_eq!(body.pointer("/generationConfig/maxOutputTokens").and_then(Value::as_u64), Some(8));
        assert!(body.pointer("/generationConfig/max_output_tokens").is_none());
    }

    /// 把若干「网络块」包成流。每个元素模拟一次 TCP 写,
    /// 分块边界完全由测试控制 —— 这正是真实故障的触发条件。
    fn chunks(v: Vec<&str>) -> impl Stream<Item = Result<Vec<u8>, std::io::Error>> + Send {
        futures_util::stream::iter(v.into_iter().map(|s| Ok(s.as_bytes().to_vec())).collect::<Vec<_>>())
    }

    async fn lines_of(body: &str) -> Vec<String> {
        sse_lines(chunks(vec![body])).map(|r| r.expect("SSE 行不应报错")).collect::<Vec<_>>().await
    }

    fn delta_content(line: &str) -> String {
        let payload = line.strip_prefix("data:").unwrap_or(line).trim();
        serde_json::from_str::<Value>(payload)
            .ok()
            .and_then(|v| v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()).map(str::to_string))
            .unwrap_or_default()
    }

    /// 服务器把最后几个 delta 与 `[DONE]` 攒进**同一个** TCP 写里发出,是 SSE 的常态。
    /// 此时 `sse_lines` 必须把块内每一条 `data:` 行都吐出来。
    #[tokio::test]
    async fn multi_line_chunk_must_emit_every_data_line() {
        let d1 = r#"data: {"choices":[{"delta":{"content":"{\"framework\":\"Vue 3\""}}]}"#;
        let d2 = r#"data: {"choices":[{"delta":{"content":",\"techStack\":[\"Vite\",\"Rust\"]}"}}]}"#;
        let body = format!("{d1}\n\n{d2}\n\ndata: [DONE]\n\n");

        let lines = lines_of(&body).await;
        assert_eq!(lines.len(), 3, "一个块里有 3 条 data 行,应全部吐出;实际只拿到 {}\n实际内容:{lines:#?}", lines.len());

        // 端到端判据:增量拼回去必须是完整可解析的 JSON(真实故障就断在这里)
        let joined: String = lines.iter().map(|l| delta_content(l)).collect();
        let facts: Value = serde_json::from_str(&joined).unwrap_or_else(|e| panic!("拼回的正文不是合法 JSON:{e}\n正文:{joined:?}"));
        assert_eq!(facts["framework"], "Vue 3");
        assert_eq!(facts["techStack"].as_array().unwrap().len(), 2);
    }

    /// 尾块没有结尾换行时(连接直接关闭),缓冲区里剩下的多行同样不能丢
    #[tokio::test]
    async fn final_chunk_without_trailing_newline_must_not_lose_lines() {
        let d1 = r#"data: {"choices":[{"delta":{"content":"AB"}}]}"#;
        let d2 = r#"data: {"choices":[{"delta":{"content":"CD"}}]}"#;
        let body = format!("{d1}\n\n{d2}");

        let lines = lines_of(&body).await;
        let joined: String = lines.iter().map(|l| delta_content(l)).collect();
        assert_eq!(joined, "ABCD", "尾块多行被整坨交给解析器就会丢内容:{lines:#?}");
    }

    /// 一个 UTF-8 多字节字符被劈在两个块之间时,不能解码成 U+FFFD。
    /// 注意:这里必须在**字节层**切,不能先 lossy 解码再传 —— 那等于测试自己把数据破坏了。
    #[tokio::test]
    async fn multibyte_char_split_across_chunks_must_survive() {
        let full = r#"data: {"choices":[{"delta":{"content":"框架"}}]}"#;
        let bytes = full.as_bytes();
        // 「框」占 3 字节,故意切在它内部
        let at = full.find('框').expect("样本里应有「框」");
        let cut = at + 1;

        let a = bytes[..cut].to_vec();
        let b = bytes[cut..].to_vec();
        let src = futures_util::stream::iter(vec![Ok(a), Ok(b)] as Vec<Result<Vec<u8>, std::io::Error>>);

        let lines: Vec<String> = sse_lines(src).map(|r| r.expect("SSE 行不应报错")).collect().await;
        let joined: String = lines.iter().map(|l| delta_content(l)).collect();
        assert_eq!(joined, "框架", "跨块多字节被 lossy 解码会留下替换符:{joined:?}");
    }
}
