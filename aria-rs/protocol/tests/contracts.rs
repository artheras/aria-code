use aria_protocol::{
    decode_message, encode_request, read_record, DialogAnswer, EnvelopeRef, Request, Scope,
    MAX_RECORD_BYTES,
};
use serde_json::{json, Value};
use std::io::{self, Cursor};

#[test]
fn producer_turn_identity_is_immutable_and_preserves_payloads() {
    use aria_protocol::TurnOwner;
    assert!(TurnOwner::new("").is_err());
    assert!(TurnOwner::new(" \n").is_err());
    let owner = TurnOwner::new("轮次-1").unwrap();
    assert!(owner.matches(Some("轮次-1")));
    assert!(!owner.matches(Some("轮次-2")));
    assert!(!owner.matches(None));
    for kind in [
        "answer.delta",
        "tool.future",
        "turn.completed",
        "approval.requested",
        "input.requested",
        "dialog.closed",
    ] {
        let value = owner
            .stamp(json!({"protocol":1,"type":kind,"future":{"opaque":[1,"你好"]}}))
            .unwrap();
        assert_eq!(value["turn_id"], "轮次-1");
        assert_eq!(value["future"], json!({"opaque":[1,"你好"]}));
        assert_eq!(owner.stamp(value.clone()).unwrap(), value);
        assert!(owner
            .stamp(json!({"protocol":1,"type":kind,"turn_id":"other"}))
            .is_err());
        assert!(owner
            .stamp(json!({"protocol":1,"type":kind,"turn_id":5}))
            .is_err());
    }
    let future = json!({"protocol":1,"type":"future.notice","turn_id":"opaque","extra":true});
    assert_eq!(owner.stamp(future.clone()).unwrap(), future);
    assert!(owner
        .stamp(json!({"protocol":2,"type":"turn.started"}))
        .is_err());
}

#[test]
fn requests_match_legacy_wire_contracts() {
    let cases = [
        (Request::Shutdown, json!({"type":"shutdown","protocol":1})),
        (
            Request::NewSession,
            json!({"type":"session.new","protocol":1}),
        ),
        (
            Request::Resume {
                session_id: "saved",
            },
            json!({"type":"session.resume","protocol":1,"session_id":"saved"}),
        ),
        (
            Request::Submit {
                turn_id: "t",
                text: "你好\n\0",
            },
            json!({"type":"turn.submit","protocol":1,"turn_id":"t","text":"你好\n\0"}),
        ),
        (
            Request::Steer {
                turn_id: Some("t"),
                text: "fix",
            },
            json!({"type":"turn.steer","protocol":1,"turn_id":"t","text":"fix"}),
        ),
        (
            Request::Cancel { turn_id: "t" },
            json!({"type":"turn.cancel","protocol":1,"turn_id":"t"}),
        ),
        (
            Request::CancelTask {
                turn_id: "t",
                task_id: "child",
            },
            json!({"type":"task.cancel","protocol":1,"turn_id":"t","task_id":"child"}),
        ),
        (
            Request::Complete {
                session_id: "s",
                text: "@文件",
            },
            json!({"type":"completion.request","protocol":1,"session_id":"s","text":"@文件"}),
        ),
        (
            Request::Respond {
                turn_id: Some("t"),
                request_id: "approve",
                answer: DialogAnswer::Choice(-1),
            },
            json!({"type":"dialog.respond","protocol":1,"turn_id":"t","request_id":"approve","choice":-1,"text":null}),
        ),
        (
            Request::Respond {
                turn_id: None,
                request_id: "secret",
                answer: DialogAnswer::Text("opaque\n值"),
            },
            json!({"type":"dialog.respond","protocol":1,"turn_id":null,"request_id":"secret","choice":null,"text":"opaque\n值"}),
        ),
    ];
    for (request, expected) in cases {
        let value = request.into_value();
        assert_eq!(value, expected);
        let record = encode_request(&value).unwrap();
        assert_eq!(record.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(decode_message(&record).unwrap(), expected);
    }
}

#[test]
fn future_kinds_and_opaque_payloads_round_trip_without_projection() {
    let value = json!({"protocol":1,"type":"extension.future","session_id":"s", "vendor":{
        "attachments":[{"type":"image","data":"opaque"}],"signature":"\u{1b}[31m",
        "tool_calls":[{"id":"call","arguments":{"future":null}}]}});
    let encoded = encode_request(&value).unwrap();
    assert_eq!(decode_message(&encoded).unwrap(), value);
    assert_eq!(EnvelopeRef::parse(&value).unwrap().scope(), Scope::Session);
}

#[test]
fn malformed_headers_are_rejected_without_guessing_a_version() {
    for value in [
        json!([]),
        json!(null),
        json!({"type":"hello"}),
        json!({"protocol":0,"type":"hello"}),
        json!({"protocol":2,"type":"hello"}),
        json!({"protocol":"1","type":"hello"}),
        json!({"protocol":true,"type":"hello"}),
        json!({"protocol":1,"type":null}),
        json!({"protocol":1,"type":3}),
    ] {
        assert!(EnvelopeRef::parse(&value).is_err());
        assert!(encode_request(&value).is_err());
        assert!(decode_message(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    assert!(decode_message(b"{partial").is_err());
    assert!(decode_message(b"\xff").is_err());
}

#[test]
fn turn_scoped_namespaces_reject_stale_or_missing_ownership() {
    for kind in [
        "answer.delta",
        "tool.completed",
        "turn.completed",
        "approval.requested",
        "input.requested",
        "dialog.closed",
        "turn.future_extension",
    ] {
        let mut value = json!({"type":kind,"protocol":1,"turn_id":"active"});
        let header = EnvelopeRef::parse(&value).unwrap();
        assert_eq!(header.scope(), Scope::Turn);
        header.require_turn(Some("active")).unwrap();
        assert!(header.require_turn(Some("stale")).is_err());
        assert!(header.require_turn(None).is_err());
        value["turn_id"] = Value::Null;
        assert!(EnvelopeRef::parse(&value)
            .unwrap()
            .require_turn(Some("active"))
            .is_err());
        assert!(EnvelopeRef::parse(&value)
            .unwrap()
            .require_turn(None)
            .is_err());
    }
    for kind in [
        "session.ready",
        "state.warning",
        "output.delta",
        "completion.result",
        "protocol.error",
        "future",
    ] {
        let value = json!({"type":kind,"protocol":1,"turn_id":"different"});
        let header = EnvelopeRef::parse(&value).unwrap();
        assert_eq!(header.scope(), Scope::Session);
        header.require_turn(None).unwrap();
        header.require_turn(Some("active")).unwrap();
    }
}

#[test]
fn framing_keeps_crlf_final_records_and_independent_stream_schemas() {
    let mut reader = Cursor::new(b"{\"type\":\"turn.started\"}\r\n{\"type\":\"turn.completed\"}");
    let first = read_record(&mut reader).unwrap().unwrap();
    assert!(first.ends_with(b"\r\n"));
    // Framing accepts the separate single-turn schema without application v1.
    assert!(decode_message(&first).is_err());
    assert_eq!(
        read_record(&mut reader).unwrap().unwrap(),
        b"{\"type\":\"turn.completed\"}"
    );
    assert!(read_record(&mut reader).unwrap().is_none());
}

#[test]
fn record_and_request_limits_include_the_newline_without_off_by_one() {
    let mut value = json!({"type":"future","protocol":1,"payload":""});
    let overhead = serde_json::to_vec(&value).unwrap().len();
    value["payload"] = json!("x".repeat(MAX_RECORD_BYTES - overhead - 1));
    let record = encode_request(&value).unwrap();
    assert_eq!(record.len(), MAX_RECORD_BYTES);
    assert_eq!(
        read_record(&mut Cursor::new(&record)).unwrap().unwrap(),
        record
    );
    assert_eq!(decode_message(&record).unwrap(), value);
    value["payload"] = json!("x".repeat(MAX_RECORD_BYTES - overhead));
    assert!(encode_request(&value).is_err());
    assert!(read_record(&mut Cursor::new(vec![b'x'; MAX_RECORD_BYTES + 1])).is_err());
    assert!(decode_message(&vec![b'x'; MAX_RECORD_BYTES + 1]).is_err());
}

#[test]
fn reader_errors_are_propagated() {
    struct Broken;
    impl io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("fixture"))
        }
    }
    let error = read_record(&mut io::BufReader::new(Broken)).unwrap_err();
    assert!(error.contains("Reading event: fixture"));
}

#[test]
fn delivery_completion_preserves_evidence_and_unknown_fields() {
    use aria_protocol::delivery::DeliveryRef;

    let mut event: Value = serde_json::from_str(include_str!(
        "../../../contracts/fixtures/delivery-report.v1.json"
    ))
    .unwrap();
    event["delivery"]["future"] = json!({"id": "opaque"});
    let delivery = DeliveryRef::from_completion(&event).unwrap();
    assert_eq!(delivery.verified(), None);
    assert!(delivery.visible());
    assert_eq!(delivery.changes()[0]["path"], "src/model.rs");
    assert_eq!(delivery.checks()[0]["passed"], true);
    assert_eq!(delivery.not_run()[0]["reason"], "No doctest target");
    assert_eq!(delivery.refusals()[0]["tool"], "write_file");
    assert_eq!(delivery.risk().unwrap().name, Some("low"));
    assert_eq!(delivery.payload()["future"]["id"], "opaque");

    event["delivery"]["verified"] = json!(false);
    assert_eq!(
        DeliveryRef::from_completion(&event).unwrap().verified(),
        Some(false)
    );
    event["delivery"]["verified"] = json!(true);
    assert_eq!(
        DeliveryRef::from_completion(&event).unwrap().verified(),
        Some(true)
    );
    event["delivery"]["show"] = json!(false);
    assert!(!DeliveryRef::from_completion(&event).unwrap().visible());
    event["type"] = json!("tool.completed");
    assert!(DeliveryRef::from_completion(&event).is_none());

    let legacy = json!({"risk_level":2,"risk_summary":"Legacy renderer"});
    assert_eq!(
        DeliveryRef::from_payload(&legacy)
            .unwrap()
            .risk()
            .unwrap()
            .summary,
        Some("Legacy renderer")
    );
    let explicit_null = json!({"risk":null,"risk_level":2});
    assert!(DeliveryRef::from_payload(&explicit_null)
        .unwrap()
        .risk()
        .is_none());
}
