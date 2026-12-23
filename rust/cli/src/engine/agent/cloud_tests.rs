use super::*;
use aria_core::execution::CancellationToken;
use std::{
    cell::RefCell,
    io::{BufRead, Read, Write},
    net::TcpListener,
};

const PROVIDERS: [CloudProvider; 3] = [
    CloudProvider::OpenAI,
    CloudProvider::Anthropic,
    CloudProvider::Gemini,
];

struct RequestRecord {
    target: String,
    body: Value,
}
struct Fixture {
    endpoint: String,
    listener: TcpListener,
    server: std::thread::JoinHandle<Vec<RequestRecord>>,
}

impl Fixture {
    // None intentionally disconnects before response headers, exercising IO errors.
    fn new(
        provider: CloudProvider,
        replies: Vec<Option<Value>>,
        before_reply: impl Fn() + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = provider.agent_endpoint_with_base(
            &format!("http://{}", listener.local_addr().unwrap()),
            "fixture",
            "fixture-key",
        );
        let worker_listener = listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let mut records = Vec::new();
            for reply in replies {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    match worker_listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "cloud fixture accept timed out"
                            );
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let record = {
                    let mut reader = std::io::BufReader::new(&mut stream);
                    let mut target = String::new();
                    reader.read_line(&mut target).unwrap();
                    let mut length = None;
                    let mut header_bytes = target.len();
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        header_bytes += line.len();
                        assert!(header_bytes < 16 * 1024);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some((key, value)) = line.split_once(':') {
                            if key.eq_ignore_ascii_case("content-length") {
                                length = Some(value.trim().parse::<usize>().unwrap());
                            }
                        }
                    }
                    let length = length.unwrap();
                    assert!(length < 1 << 20);
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    RequestRecord {
                        target,
                        body: serde_json::from_slice(&body).unwrap(),
                    }
                };
                records.push(record);
                before_reply();
                if let Some(reply) = reply {
                    let body = reply.to_string();
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    stream.write_all(response.as_bytes()).unwrap();
                    // Cancelled clients may already have abandoned the response.
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
            }
            records
        });
        Self {
            endpoint,
            listener,
            server,
        }
    }

    fn finish(self) -> Vec<RequestRecord> {
        let records = self.server.join().unwrap();
        match self.listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
            _ => panic!("agent made an unexpected extra provider request"),
        }
        records
    }
}

fn tool_reply(provider: CloudProvider) -> Value {
    let calls: Vec<_> = ["first.txt", "never.txt"].into_iter().enumerate().map(|(index, path)| {
        let args = json!({"path":path,"content":path});
        match provider {
            CloudProvider::Anthropic => json!({"type":"tool_use","id":format!("call-{index}"),"name":"write_file","input":args}),
            CloudProvider::Gemini => json!({"functionCall":{"name":"write_file","args":args}}),
            _ => json!({"id":format!("call-{index}"),"type":"function","function":{"name":"write_file","arguments":args.to_string()}}),
        }
    }).collect();
    match provider {
        CloudProvider::Anthropic => json!({"content":calls}),
        CloudProvider::Gemini => json!({"candidates":[{"content":{"parts":calls}}]}),
        _ => json!({"choices":[{"message":{"content":"","tool_calls":calls}}]}),
    }
}

fn final_reply(provider: CloudProvider) -> Value {
    match provider {
        CloudProvider::Anthropic => json!({"content":[{"type":"text","text":"done"}]}),
        CloudProvider::Gemini => json!({"candidates":[{"content":{"parts":[{"text":"done"}]}}]}),
        _ => json!({"choices":[{"message":{"content":"done"}}]}),
    }
}

fn run_fixture(
    provider: CloudProvider,
    fixture: &Fixture,
    root: &Path,
    token: &CancellationToken,
    on_start: &mut impl FnMut(&str, &Value),
    on_done: &mut impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_cloud_agent_at_endpoint(
        provider,
        &fixture.endpoint,
        "fixture-key",
        "fixture",
        root,
        &[
            ("user".into(), "prior question".into()),
            ("assistant".into(), "prior answer".into()),
        ],
        "Write files",
        true,
        3,
        Duration::from_secs(5),
        &|| token.is_cancelled(),
        on_start,
        on_done,
    )
}

#[test]
fn cancellation_after_first_write_stops_all_cloud_protocols() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(provider, vec![Some(tool_reply(provider))], || {});
        let token = CancellationToken::default();
        let events = RefCell::new(Vec::new());
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, args| {
                assert!(!dir.path().join(args["path"].as_str().unwrap()).exists());
                events.borrow_mut().push("start");
            },
            &mut |_, _, output| {
                assert_eq!(output["ok"], true);
                events.borrow_mut().push("done");
                token.cancel();
            },
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(*events.borrow(), vec!["start", "done"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
            "first.txt"
        );
        assert!(!dir.path().join("never.txt").exists());
        let rows = super::super::journal::list(dir.path()).unwrap();
        let id = rows["executions"][0]["id"].as_str().unwrap();
        let record = super::super::journal::show(dir.path(), id).unwrap();
        assert_eq!(record["status"], "cancelled");
        assert_eq!(record["tools"][0]["outcome"], "result_recorded");
        assert_eq!(record["tools"][1]["outcome"], "not_dispatched");
        assert_eq!(fixture.finish().len(), 1);
    }
}

#[test]
fn cancellation_in_start_callback_prevents_cloud_tool_side_effects() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(provider, vec![Some(tool_reply(provider))], || {});
        let token = CancellationToken::default();
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, _| token.cancel(),
            &mut |_, _, _| panic!("cancelled tool executed"),
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert!(!dir.path().join("first.txt").exists());
        assert!(!dir.path().join("never.txt").exists());
        assert_eq!(fixture.finish().len(), 1);
    }
}

#[test]
fn pre_cancelled_cloud_turn_does_not_make_a_request() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(provider, vec![], || {});
        let token = CancellationToken::default();
        token.cancel();
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, _| panic!("tool started"),
            &mut |_, _, _| panic!("tool executed"),
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert!(fixture.finish().is_empty());
    }
}

#[test]
fn late_tool_responses_and_final_answers_are_discarded_after_cancellation() {
    for provider in PROVIDERS {
        for reply in [tool_reply(provider), final_reply(provider)] {
            let dir = tempfile::tempdir().unwrap();
            let token = CancellationToken::default();
            let server_token = token.clone();
            let fixture = Fixture::new(provider, vec![Some(reply)], move || server_token.cancel());
            let result = run_fixture(
                provider,
                &fixture,
                dir.path(),
                &token,
                &mut |_, _| panic!("late tool dispatched"),
                &mut |_, _, _| panic!("late tool executed"),
            );
            assert_eq!(result.unwrap_err(), "cancelled");
            assert!(!dir.path().join("first.txt").exists());
            assert_eq!(fixture.finish().len(), 1);
        }
    }
}

#[test]
fn cancellation_wins_over_a_concurrent_transport_error() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::default();
        let server_token = token.clone();
        let fixture = Fixture::new(provider, vec![None], move || server_token.cancel());
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, _| panic!("tool started"),
            &mut |_, _, _| panic!("tool executed"),
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(fixture.finish().len(), 1);
    }
}

#[test]
fn successful_cloud_turns_keep_protocol_specific_tool_result_ids_and_order() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(
            provider,
            vec![Some(tool_reply(provider)), Some(final_reply(provider))],
            || {},
        );
        let token = CancellationToken::default();
        let mut completed = 0;
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, _| {},
            &mut |_, _, output| {
                assert_eq!(output["ok"], true);
                completed += 1;
            },
        );
        assert_eq!(result.unwrap(), "done");
        assert_eq!(completed, 2);
        let records = fixture.finish();
        assert_eq!(records.len(), 2);
        match provider {
            CloudProvider::Anthropic => {
                assert!(records[0].target.starts_with("POST /v1/messages "));
                let messages = records[1].body["messages"].as_array().unwrap();
                let results = &messages.last().unwrap()["content"];
                assert_eq!(results[0]["tool_use_id"], "call-0");
                assert_eq!(results[1]["tool_use_id"], "call-1");
            }
            CloudProvider::Gemini => {
                assert!(records[0]
                    .target
                    .starts_with("POST /v1beta/models/fixture:generateContent?key=fixture-key "));
                let contents = records[1].body["contents"].as_array().unwrap();
                let results = &contents.last().unwrap()["parts"];
                assert_eq!(results.as_array().unwrap().len(), 2);
                assert_eq!(results[0]["functionResponse"]["name"], "write_file");
                assert_eq!(results[1]["functionResponse"]["name"], "write_file");
                assert!(results[0]["functionResponse"]["response"]["result"]
                    .as_str()
                    .unwrap()
                    .contains("first.txt"));
                assert!(results[1]["functionResponse"]["response"]["result"]
                    .as_str()
                    .unwrap()
                    .contains("never.txt"));
            }
            _ => {
                assert!(records[0].target.starts_with("POST /v1/chat/completions "));
                let messages = records[1].body["messages"].as_array().unwrap();
                assert_eq!(messages[messages.len() - 2]["tool_call_id"], "call-0");
                assert_eq!(messages[messages.len() - 1]["tool_call_id"], "call-1");
            }
        }
    }
}

#[test]
fn uncancelled_transport_errors_remain_failures() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(provider, vec![None], || {});
        let token = CancellationToken::default();
        let result = run_fixture(
            provider,
            &fixture,
            dir.path(),
            &token,
            &mut |_, _| panic!("tool started"),
            &mut |_, _, _| panic!("tool executed"),
        );
        let error = result.unwrap_err();
        assert!(error.contains("agent request failed"));
        assert_ne!(error, "cancelled");
        assert_eq!(fixture.finish().len(), 1);
    }
}

#[test]
fn cancellation_after_last_tool_wins_over_round_exhaustion() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(provider, vec![Some(tool_reply(provider))], || {});
        let token = CancellationToken::default();
        let mut completed = 0;
        let result = run_cloud_agent_at_endpoint(
            provider,
            &fixture.endpoint,
            "fixture-key",
            "fixture",
            dir.path(),
            &[],
            "Write files",
            true,
            1,
            Duration::from_secs(5),
            &|| token.is_cancelled(),
            &mut |_, _| {},
            &mut |_, _, output| {
                assert_eq!(output["ok"], true);
                completed += 1;
                if completed == 2 {
                    token.cancel();
                }
            },
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(completed, 2);
        assert!(dir.path().join("first.txt").exists());
        assert!(dir.path().join("never.txt").exists());
        assert_eq!(fixture.finish().len(), 1);
    }
}

fn single_list_reply(provider: CloudProvider, id: &str) -> Value {
    let args = json!({"path": "."});
    match provider {
        CloudProvider::Anthropic => json!({
            "content": [{"type": "tool_use", "id": id, "name": "list_files", "input": args}]
        }),
        CloudProvider::Gemini => json!({
            "candidates": [{"content": {"parts": [{"functionCall": {"name": "list_files", "args": args}}]}}]
        }),
        _ => json!({
            "choices": [{"message": {"content": "", "tool_calls": [{
                "id": id,
                "type": "function",
                "function": {"name": "list_files", "arguments": args.to_string()}
            }]}}]
        }),
    }
}

#[test]
fn repeat_call_guard_breaks_loop_without_orphan_tool_calls_on_all_cloud_protocols() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(
            provider,
            vec![
                Some(single_list_reply(provider, "call-1")),
                Some(single_list_reply(provider, "call-2")),
                Some(single_list_reply(provider, "call-3")),
                Some(final_reply(provider)),
            ],
            || {},
        );
        let token = CancellationToken::default();
        let mut tool_calls = 0;
        let result = run_cloud_agent_at_endpoint(
            provider,
            &fixture.endpoint,
            "fixture-key",
            "fixture",
            dir.path(),
            &[],
            "Inspect files",
            false,
            5,
            Duration::from_secs(5),
            &|| token.is_cancelled(),
            &mut |_, _| {},
            &mut |_, _, _| tool_calls += 1,
        );
        assert_eq!(result.unwrap(), "done");
        // With RepeatCallGuard::new(2), the third identical list_files call is intercepted.
        assert_eq!(tool_calls, 2);
        let records = fixture.finish();
        assert_eq!(records.len(), 4);
        let last_body = records[3].body.to_string();
        assert!(
            last_body.contains(super::super::turn_recovery::REPEATED_TOOL_CALL_DIRECTIVE),
            "expected repeat directive for {provider:?}: {last_body}"
        );
        // The intercepted call id must never appear as an orphaned tool call in the next request.
        assert!(
            !last_body.contains("call-3"),
            "found orphaned call-3 for {provider:?}: {last_body}"
        );
    }
}

#[test]
fn budget_exhaustion_stops_gracefully_on_all_cloud_protocols() {
    for provider in PROVIDERS {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(
            provider,
            vec![Some(single_list_reply(provider, "call-1"))],
            || {},
        );
        let token = CancellationToken::default();
        let mut tool_calls = 0;
        let result = super::cloud_loops::with_step_budget_override(1, || {
            run_cloud_agent_at_endpoint(
                provider,
                &fixture.endpoint,
                "fixture-key",
                "fixture",
                dir.path(),
                &[],
                "Inspect files",
                false,
                5,
                Duration::from_secs(5),
                &|| token.is_cancelled(),
                &mut |_, _| {},
                &mut |_, _, _| tool_calls += 1,
            )
        });
        let text = result.unwrap();
        assert!(
            text.contains("Stopped early because maximum tool step budget reached"),
            "unexpected message for {provider:?}: {text}"
        );
        assert_eq!(tool_calls, 0);
        assert_eq!(fixture.finish().len(), 1);
    }
}
