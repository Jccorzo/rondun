//! A loopback provider for the real tools in a throwaway repository.
//! Each scripted command appends one line to a test file. Retries after the limit
//! keep getting the same refusal. No request bodies or headers are logged.
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct ModelServer {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ModelServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ModelServer {
    /// Set the provider's API base to the returned URL plus /v1, or just the URL
    /// for Claude Code. Start one instance for each run.
    pub async fn start(turns: usize) -> Self {
        Self::serve(turns, true).await
    }

    /// The next tool gets one command and then a normal end of turn.
    pub async fn completing() -> Self {
        Self::serve(1, false).await
    }

    async fn serve(turns: usize, limit: bool) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let calls = Arc::new(AtomicUsize::new(0));
            while let Ok((stream, _)) = listener.accept().await {
                let calls = calls.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        respond(req, calls.clone(), turns, limit)
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .keep_alive(false)
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self { url, task }
    }
}

fn reply(status: StatusCode, kind: &str, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", kind)
        .body(Full::new(body.into()))
        .unwrap()
}

async fn respond(
    req: Request<Incoming>,
    calls: Arc<AtomicUsize>,
    turns: usize,
    limit: bool,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = req.uri().path().to_owned();
    if req.method() != hyper::Method::POST
        || !matches!(
            path.as_str(),
            "/v1/responses" | "/v1/messages" | "/v1/chat/completions"
        )
    {
        return Ok(reply(
            StatusCode::NOT_FOUND,
            "application/json",
            "{}".into(),
        ));
    }
    let Ok(bytes) = Limited::new(req.into_body(), 8 * 1024 * 1024)
        .collect()
        .await
    else {
        return Ok(reply(
            StatusCode::PAYLOAD_TOO_LARGE,
            "application/json",
            "{}".into(),
        ));
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes.to_bytes()) else {
        return Ok(reply(
            StatusCode::BAD_REQUEST,
            "application/json",
            "{}".into(),
        ));
    };
    let tools: Vec<&str> = body["tools"]
        .as_array()
        .map(|t| {
            t.iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    // OpenCode's tools: it gets a file write, which its plugin reports to rondun.
    let opencode = !tools.contains(&"run_terminal_command") && tools.contains(&"write");
    // Grok asks for a title separately, and OpenCode with its small model, which the tests
    // name `title`. Neither may consume the first edit.
    let grok_title = !tools.is_empty() && !opencode && !tools.contains(&"run_terminal_command");
    if path == "/v1/chat/completions" && (grok_title || body["model"] == "title") {
        return Ok(reply(
            StatusCode::OK,
            "text/event-stream",
            chat(json!({"content":"Test"}), "stop"),
        ));
    }
    let n = calls.fetch_add(1, Ordering::Relaxed);
    if n >= turns && !limit {
        let stream = match path.as_str() {
            "/v1/messages" => events(&[
                json!({"type":"message_start","message":{"id":"msg_done","type":"message","role":"assistant","model":"claude-sonnet-4-5","content":[],"stop_reason":null,"usage":{"input_tokens":1,"output_tokens":1}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Done"}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}),
                json!({"type":"message_stop"}),
            ]),
            "/v1/responses" => {
                let item = json!({"id":"msg_done","type":"message","role":"assistant","content":[{"type":"output_text","text":"Done","annotations":[]}]});
                events(&[
                    json!({"type":"response.created","response":{"id":"resp_done"}}),
                    json!({"type":"response.output_item.done","output_index":0,"item":item}),
                    json!({"type":"response.completed","response":{"id":"resp_done","status":"completed","output":[item]}}),
                ])
            }
            _ => chat(json!({"role":"assistant","content":"Done"}), "stop"),
        };
        return Ok(reply(StatusCode::OK, "text/event-stream", stream));
    }
    if n >= turns {
        let error = match path.as_str() {
            "/v1/messages" => {
                json!({"type":"error","error":{"type":"rate_limit_error","message":"Rate limit reached"}})
            }
            "/v1/responses" => {
                json!({"error":{"type":"usage_limit_reached","message":"You've hit your usage limit."}})
            }
            _ => json!({"error":{"code":"rate_limit","message":"Rate limit reached"}}),
        };
        let mut response = reply(
            StatusCode::TOO_MANY_REQUESTS,
            "application/json",
            error.to_string(),
        );
        if path == "/v1/messages" {
            response.headers_mut().insert(
                "x-should-retry",
                hyper::header::HeaderValue::from_static("false"),
            );
            response
                .headers_mut()
                .insert("retry-after", hyper::header::HeaderValue::from_static("1"));
        }
        // OpenCode waits as long as a provider's limit says before it tries again.
        if opencode {
            response.headers_mut().insert(
                "retry-after",
                hyper::header::HeaderValue::from_static("3600"),
            );
        }
        return Ok(response);
    }
    // Grok can approve one exact script in headless mode. It rejects redirection.
    let cmd = if path == "/v1/chat/completions" {
        format!("sh limit-test.sh turn-{n}")
    } else {
        format!("echo turn-{n} >> limit-test.txt")
    };
    let id = format!("call_{n}");
    let stream = match path.as_str() {
        "/v1/messages" => messages(&id, &cmd),
        "/v1/responses" => responses(&id, &cmd),
        _ if opencode => chat(
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
            "function":{"name":"write","arguments":json!({"filePath":"limit-test.txt","content":format!("turn-{n}\n")}).to_string()}}]}),
            "tool_calls",
        ),
        _ => chat(
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
            "function":{"name":"run_terminal_command","arguments":json!({"command":cmd,"description":"Edit the test file"}).to_string()}}]}),
            "tool_calls",
        ),
    };
    Ok(reply(StatusCode::OK, "text/event-stream", stream))
}

fn chat(delta: Value, finish: &str) -> String {
    let chunk = |delta: Value, reason: Option<&str>| {
        json!({"id":"chatcmpl-test","model":"grok-4.7",
        "created":1,"object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":reason}]})
    };
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        chunk(delta, None),
        chunk(json!({}), Some(finish))
    )
}

fn events(values: &[Value]) -> String {
    values
        .iter()
        .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
        .collect()
}

fn messages(id: &str, cmd: &str) -> String {
    let usage = json!({"input_tokens":1,"output_tokens":1});
    events(&[
        json!({"type":"message_start","message":{"id":format!("msg_{id}"),"type":"message","role":"assistant","model":"claude-sonnet-4-5","content":[],"stop_reason":null,"usage":usage}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"Bash","id":id,"input":{}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":json!({"command":cmd}).to_string()}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":usage}),
        json!({"type":"message_stop"}),
    ])
}

fn responses(id: &str, cmd: &str) -> String {
    let response = format!("resp_{id}");
    let item = json!({"type":"function_call","id":format!("fc_{id}"),"call_id":id,"name":"exec_command","arguments":json!({"cmd":cmd}).to_string()});
    events(&[
        json!({"type":"response.created","response":{"id":response}}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":response,"status":"completed","output":[item]}}),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn post(server: &ModelServer, path: &str, body: &str) -> String {
        let mut socket =
            tokio::net::TcpStream::connect(server.url.strip_prefix("http://").unwrap())
                .await
                .unwrap();
        let request = format!(
            "POST /v1/{path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn the_next_tool_finishes_normally() {
        for path in ["messages", "responses", "chat/completions"] {
            let server = ModelServer::completing().await;
            assert!(post(&server, path, "{}").await.contains("limit-test."));
            assert!(post(&server, path, "{}").await.contains("Done"));
        }
    }

    /// OpenCode's title request (its small model, named `title` in the tests) gets text; its
    /// turn gets a file write.
    #[tokio::test]
    async fn opencode_gets_a_title_then_a_write() {
        let server = ModelServer::completing().await;
        let title = post(&server, "chat/completions", r#"{"model":"title"}"#).await;
        assert!(title.contains("Test") && !title.contains("tool_calls"));
        let tools =
            r#"{"model":"m","tools":[{"function":{"name":"bash"}},{"function":{"name":"write"}}]}"#;
        let turn = post(&server, "chat/completions", tools).await;
        assert!(
            turn.contains(r#"\"name\":\"write\""#) || turn.contains("\"write\""),
            "{turn}"
        );
        assert!(turn.contains("limit-test.txt") && turn.contains("turn-0"));
        assert!(
            post(&server, "chat/completions", tools)
                .await
                .contains("Done")
        );
    }

    #[tokio::test]
    async fn each_provider_edits_twice_then_refuses_every_retry() {
        for (path, tool, error) in [
            ("responses", "exec_command", "usage_limit_reached"),
            ("messages", "Bash", "rate_limit_error"),
            ("chat/completions", "run_terminal_command", "rate_limit"),
        ] {
            let server = ModelServer::start(2).await;
            if path == "chat/completions" {
                let title = post(
                    &server,
                    path,
                    r#"{"tools":[{"function":{"name":"session_title"}}]}"#,
                )
                .await;
                assert!(title.contains("Test"));
            }
            for n in 0..2 {
                let answer = post(&server, path, "{}").await;
                assert!(answer.starts_with("HTTP/1.1 200") && answer.contains(tool));
                assert!(answer.contains(&format!("turn-{n}")));
            }
            for _ in 0..2 {
                let answer = post(&server, path, "{}").await;
                assert!(answer.starts_with("HTTP/1.1 429") && answer.contains(error));
            }
        }
    }
}
