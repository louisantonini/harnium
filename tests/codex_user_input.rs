#[path = "."]
mod interfaces {
    #[allow(dead_code)]
    #[path = "../src/harnesses/codex/interfaces/app_server.rs"]
    pub mod app_server;
}

#[path = "."]
mod capabilities {
    #[path = "."]
    pub mod user_input {
        #[allow(dead_code)]
        #[path = "../src/harnesses/codex/capabilities/user_input/rpc.rs"]
        pub mod rpc;
    }
}

use capabilities::user_input::rpc::{
    AnswerKind, PendingUserInputRequests, QuestionAnswer, QuestionInputMode,
    REQUEST_USER_INPUT_METHOD, SERVER_REQUEST_RESOLVED_METHOD, SessionEvent, USER_NOTE_PREFIX,
    UserInputError, UserInputOption, UserInputQuestion, UserInputRequest, UserInputSession,
    build_reply, parse_server_request_frame, parse_server_request_resolved,
    parse_server_request_value,
};
use interfaces::app_server::{
    Config, InitializeCapabilities, Notification, RequestId, TARGET_CODEX_REVISION,
    codex_stdio_command,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-{prefix}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mock_python_command(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    cmd
}

#[test]
fn parses_request_user_input_with_integer_id_and_builds_choice_and_free_text_replies() {
    let raw = json!({
        "id": 77,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "thr_123",
            "turnId": "turn_456",
            "itemId": "call_789",
            "isBlocking": true,
            "autoResolutionMs": 60000,
            "questions": [
                {
                    "id": "deploy_target",
                    "header": "Target",
                    "question": "Which environment should be updated?",
                    "isOther": false,
                    "isSecret": false,
                    "options": [
                        {"label": "Staging (Recommended)", "description": "Deploy to staging first."},
                        {"label": "Production", "description": "Deploy directly to production."}
                    ]
                },
                {
                    "id": "rollback_plan",
                    "header": "Rollback",
                    "question": "How should failures be handled?",
                    "isOther": true,
                    "isSecret": false,
                    "options": [
                        {"label": "Auto rollback", "description": "Revert automatically on health failure."},
                        {"label": "Keep state", "description": "Leave state for inspection."}
                    ]
                },
                {
                    "id": "release_note",
                    "header": "Notes",
                    "question": "Enter release notes for the audit log.",
                    "isOther": false,
                    "isSecret": true,
                    "options": null
                }
            ]
        }
    })
    .to_string();

    let parsed = parse_server_request_frame(&raw).expect("parse requestUserInput");
    assert_eq!(parsed.request_id(), &RequestId::Integer(77));
    assert_eq!(parsed.method(), REQUEST_USER_INPUT_METHOD);
    assert_eq!(parsed.thread_id, "thr_123");
    assert_eq!(parsed.turn_id, "turn_456");
    assert_eq!(parsed.item_id, "call_789");
    assert!(parsed.is_blocking);
    assert_eq!(parsed.auto_resolution_ms, Some(60_000));
    assert_eq!(parsed.questions.len(), 3);

    assert_eq!(
        parsed.question("deploy_target").unwrap().input_mode(),
        QuestionInputMode::ChoiceOnly
    );
    assert_eq!(
        parsed.question("rollback_plan").unwrap().input_mode(),
        QuestionInputMode::ChoiceOrFreeText
    );
    let release_q = parsed.question("release_note").unwrap();
    assert_eq!(release_q.input_mode(), QuestionInputMode::FreeTextOnly);
    assert!(release_q.is_secret);
    assert!(release_q.allows_free_text());
    assert!(!release_q.has_offered_choices());

    let answers = BTreeMap::from([
        (
            "deploy_target".to_string(),
            QuestionAnswer::choice_with_note("Staging (Recommended)", "check metrics first"),
        ),
        (
            "rollback_plan".to_string(),
            QuestionAnswer::free_text("Pause rollout and page on-call"),
        ),
        (
            "release_note".to_string(),
            QuestionAnswer::free_text("Ticket #42"),
        ),
    ]);

    let reply = build_reply(&parsed, &RequestId::Integer(77), &answers).expect("build reply");
    assert_eq!(reply.request_id, RequestId::Integer(77));
    assert_eq!(reply.answers["deploy_target"].kind, AnswerKind::Choice);
    assert_eq!(reply.answers["rollback_plan"].kind, AnswerKind::FreeText);
    assert_eq!(reply.answers["release_note"].kind, AnswerKind::FreeText);

    assert_eq!(
        reply.to_wire_json(),
        json!({
            "id": 77,
            "result": {
                "answers": {
                    "deploy_target": {
                        "answers": [
                            "Staging (Recommended)",
                            "user_note: check metrics first"
                        ]
                    },
                    "rollback_plan": {
                        "answers": ["user_note: Pause rollout and page on-call"]
                    },
                    "release_note": {
                        "answers": ["user_note: Ticket #42"]
                    }
                }
            }
        })
    );
}

#[test]
fn defaults_missing_is_blocking_to_true_and_preserves_string_request_id() {
    let value = json!({
        "id": "req-input-9",
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "thr_s",
            "turnId": "turn_s",
            "itemId": "call_s",
            "questions": [{
                "id": "q1",
                "header": "Confirm",
                "question": "Continue?",
                "options": [
                    {"label": "Yes", "description": "Proceed."},
                    {"label": "No", "description": "Abort."}
                ]
            }]
        }
    });

    let parsed = parse_server_request_value(&value).expect("parse string id request");
    assert_eq!(
        parsed.request_id(),
        &RequestId::String("req-input-9".into())
    );
    assert!(parsed.is_blocking);
    assert_eq!(parsed.auto_resolution_ms, None);
    assert!(!parsed.questions[0].is_other);
    assert!(!parsed.questions[0].is_secret);

    let answers = BTreeMap::from([("q1".to_string(), QuestionAnswer::choice("Yes"))]);
    let reply = build_reply(&parsed, &RequestId::String("req-input-9".into()), &answers)
        .expect("build string id reply");
    assert_eq!(
        reply.to_wire_json(),
        json!({
            "id": "req-input-9",
            "result": {
                "answers": {
                    "q1": {
                        "answers": ["Yes"]
                    }
                }
            }
        })
    );
}

#[test]
fn enforces_offered_choices_and_distinguishes_free_text() {
    let request = UserInputRequest {
        request_id: RequestId::Integer(10),
        thread_id: "thr_1".into(),
        turn_id: "turn_1".into(),
        item_id: "call_1".into(),
        is_blocking: true,
        auto_resolution_ms: None,
        questions: vec![
            UserInputQuestion {
                id: "strict_choice".into(),
                header: "Mode".into(),
                question: "Select mode".into(),
                is_other: false,
                is_secret: false,
                options: Some(vec![
                    UserInputOption {
                        label: "Fast".into(),
                        description: "Quick path".into(),
                    },
                    UserInputOption {
                        label: "Safe".into(),
                        description: "Careful path".into(),
                    },
                ]),
            },
            UserInputQuestion {
                id: "choice_or_other".into(),
                header: "Scope".into(),
                question: "Select scope or explain".into(),
                is_other: true,
                is_secret: false,
                options: Some(vec![UserInputOption {
                    label: "Minimal".into(),
                    description: "Touch one file".into(),
                }]),
            },
            UserInputQuestion {
                id: "free_only".into(),
                header: "Reason".into(),
                question: "Why?".into(),
                is_other: false,
                is_secret: false,
                options: None,
            },
        ],
    };

    // 1. FreeText on ChoiceOnly question -> rejected.
    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::free_text("Fast")),
            ("choice_or_other".into(), QuestionAnswer::choice("Minimal")),
            ("free_only".into(), QuestionAnswer::free_text("Because")),
        ]),
    )
    .expect_err("free text on choice-only question must fail");
    assert!(matches!(
        err,
        UserInputError::FreeTextNotAllowed { ref question_id } if question_id == "strict_choice"
    ));

    // 2. Unlisted Choice on ChoiceOrFreeText question -> still rejected (never silently treated as free text).
    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::choice("Fast")),
            (
                "choice_or_other".into(),
                QuestionAnswer::choice("Custom value"),
            ),
            ("free_only".into(), QuestionAnswer::free_text("Because")),
        ]),
    )
    .expect_err("unlisted choice must fail even when isOther is true");
    assert!(matches!(
        err,
        UserInputError::InvalidChoice {
            ref question_id,
            ref choice,
            ref offered,
        } if question_id == "choice_or_other"
            && choice == "Custom value"
            && offered == &vec!["Minimal".to_string()]
    ));

    // 3. Case-mismatched choice -> rejected.
    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::choice("fast")),
            ("choice_or_other".into(), QuestionAnswer::choice("Minimal")),
            ("free_only".into(), QuestionAnswer::free_text("Because")),
        ]),
    )
    .expect_err("case-mismatched choice must fail");
    assert!(matches!(
        err,
        UserInputError::InvalidChoice { ref question_id, .. } if question_id == "strict_choice"
    ));

    // 4. Choice on FreeTextOnly question -> rejected.
    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::choice("Fast")),
            ("choice_or_other".into(), QuestionAnswer::choice("Minimal")),
            ("free_only".into(), QuestionAnswer::choice("Anything")),
        ]),
    )
    .expect_err("choice on free-text-only question must fail");
    assert!(matches!(
        err,
        UserInputError::ChoiceNotOffered { ref question_id } if question_id == "free_only"
    ));

    // 5. Empty free text and empty choice note -> rejected.
    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::choice("Fast")),
            ("choice_or_other".into(), QuestionAnswer::choice("Minimal")),
            ("free_only".into(), QuestionAnswer::free_text("   ")),
        ]),
    )
    .expect_err("empty free text must fail");
    assert!(matches!(
        err,
        UserInputError::EmptyFreeText { ref question_id } if question_id == "free_only"
    ));

    let err = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            (
                "strict_choice".into(),
                QuestionAnswer::choice_with_note("Fast", "  "),
            ),
            ("choice_or_other".into(), QuestionAnswer::choice("Minimal")),
            ("free_only".into(), QuestionAnswer::free_text("ok")),
        ]),
    )
    .expect_err("empty note must fail");
    assert!(matches!(
        err,
        UserInputError::EmptyNote { ref question_id } if question_id == "strict_choice"
    ));

    // 6. FreeText whose text matches an option label is still distinguished from Choice on wire.
    let reply = build_reply(
        &request,
        &RequestId::Integer(10),
        &BTreeMap::from([
            ("strict_choice".into(), QuestionAnswer::choice("Fast")),
            (
                "choice_or_other".into(),
                QuestionAnswer::free_text("Minimal"),
            ),
            ("free_only".into(), QuestionAnswer::free_text("Audit")),
        ]),
    )
    .expect("valid mixed choice and free text");
    assert_eq!(reply.answers["strict_choice"].kind, AnswerKind::Choice);
    assert_eq!(reply.answers["strict_choice"].wire_answers, vec!["Fast"]);
    assert_eq!(reply.answers["choice_or_other"].kind, AnswerKind::FreeText);
    assert_eq!(
        reply.answers["choice_or_other"].wire_answers,
        vec![format!("{USER_NOTE_PREFIX}Minimal")]
    );
}

#[test]
fn rejects_mismatched_id_missing_or_unknown_questions_and_malformed_requests() {
    let valid_frame = json!({
        "id": 5,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "call_1",
            "questions": [{
                "id": "q1",
                "header": "H",
                "question": "Q?",
                "options": [{"label": "A", "description": "Option A"}]
            }]
        }
    });
    let req = parse_server_request_value(&valid_frame).expect("valid request");

    assert!(matches!(
        build_reply(
            &req,
            &RequestId::Integer(6),
            &BTreeMap::from([("q1".into(), QuestionAnswer::choice("A"))]),
        ),
        Err(UserInputError::RequestIdMismatch {
            expected: RequestId::Integer(6),
            actual: RequestId::Integer(5),
        })
    ));

    assert!(matches!(
        build_reply(&req, &RequestId::Integer(5), &BTreeMap::new()),
        Err(UserInputError::MissingAnswer { ref question_id }) if question_id == "q1"
    ));

    assert!(matches!(
        build_reply(
            &req,
            &RequestId::Integer(5),
            &BTreeMap::from([
                ("q1".into(), QuestionAnswer::choice("A")),
                ("extra".into(), QuestionAnswer::free_text("nope")),
            ]),
        ),
        Err(UserInputError::UnknownQuestionId { ref question_id }) if question_id == "extra"
    ));

    // Malformed: empty questions, duplicate question ids, duplicate option labels, non-requestUserInput.
    let empty_questions = json!({
        "id": 1,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "t",
            "turnId": "u",
            "itemId": "i",
            "questions": []
        }
    });
    assert!(matches!(
        parse_server_request_value(&empty_questions),
        Err(UserInputError::InvalidRequest(_))
    ));

    let dup_questions = json!({
        "id": 1,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "t",
            "turnId": "u",
            "itemId": "i",
            "questions": [
                {"id": "dup", "header": "A", "question": "Q1?", "options": null},
                {"id": "dup", "header": "B", "question": "Q2?", "options": null}
            ]
        }
    });
    assert!(matches!(
        parse_server_request_value(&dup_questions),
        Err(UserInputError::InvalidRequest(_))
    ));

    let dup_options = json!({
        "id": 1,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "t",
            "turnId": "u",
            "itemId": "i",
            "questions": [{
                "id": "q1",
                "header": "A",
                "question": "Q1?",
                "options": [
                    {"label": "Same", "description": "One"},
                    {"label": "Same", "description": "Two"}
                ]
            }]
        }
    });
    assert!(matches!(
        parse_server_request_value(&dup_options),
        Err(UserInputError::InvalidRequest(_))
    ));

    for other_method in [
        "item/commandExecution/requestApproval",
        "item/fileChange/requestApproval",
        "item/tool/call",
        "mcpServer/elicitation/request",
    ] {
        let other = json!({
            "id": 99,
            "method": other_method,
            "params": {}
        });
        assert!(matches!(
            parse_server_request_value(&other),
            Err(UserInputError::UnsupportedServerRequest {
                id: RequestId::Integer(99),
                ref method,
            }) if method == other_method
        ));
    }
}

#[test]
fn pending_registry_preserves_request_on_validation_error_and_tracks_resolution() {
    let req = parse_server_request_value(&json!({
        "id": 11,
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "call_1",
            "questions": [{
                "id": "q1",
                "header": "Pick",
                "question": "A or B?",
                "options": [
                    {"label": "A", "description": "First"},
                    {"label": "B", "description": "Second"}
                ]
            }]
        }
    }))
    .expect("parse req");

    let mut pending = PendingUserInputRequests::new();
    pending.register(req.clone()).expect("register");
    assert_eq!(pending.len(), 1);
    assert!(matches!(
        pending.register(req),
        Err(UserInputError::DuplicateRequestId(RequestId::Integer(11)))
    ));

    // Invalid choice must not consume the pending request.
    assert!(matches!(
        pending.reply(
            &RequestId::Integer(11),
            &BTreeMap::from([("q1".into(), QuestionAnswer::choice("C"))]),
        ),
        Err(UserInputError::InvalidChoice { .. })
    ));
    assert_eq!(pending.len(), 1);

    // Valid choice resolves it once.
    let reply = pending
        .reply(
            &RequestId::Integer(11),
            &BTreeMap::from([("q1".into(), QuestionAnswer::choice("B"))]),
        )
        .expect("valid reply");
    assert_eq!(reply.answers["q1"].wire_answers, vec!["B"]);
    assert!(pending.is_empty());

    // Second reply fails as AlreadyResolved.
    assert!(matches!(
        pending.reply(
            &RequestId::Integer(11),
            &BTreeMap::from([("q1".into(), QuestionAnswer::choice("A"))]),
        ),
        Err(UserInputError::AlreadyResolved(RequestId::Integer(11)))
    ));

    // serverRequest/resolved clears a pending request.
    let req2 = parse_server_request_value(&json!({
        "id": "str-12",
        "method": REQUEST_USER_INPUT_METHOD,
        "params": {
            "threadId": "thr_1",
            "turnId": "turn_2",
            "itemId": "call_2",
            "questions": [{
                "id": "q1",
                "header": "Note",
                "question": "Anything else?",
                "options": null
            }]
        }
    }))
    .expect("parse req2");
    pending.register(req2).expect("register req2");
    let resolved = parse_server_request_resolved(&Notification {
        method: SERVER_REQUEST_RESOLVED_METHOD.into(),
        params: Some(json!({"threadId": "thr_1", "requestId": "str-12"})),
    })
    .expect("parse resolved")
    .expect("Some(resolved)");
    assert!(pending.mark_resolved(&resolved));
    assert!(matches!(
        pending.reply(
            &RequestId::String("str-12".into()),
            &BTreeMap::from([("q1".into(), QuestionAnswer::free_text("late"))]),
        ),
        Err(UserInputError::AlreadyResolved(RequestId::String(_)))
    ));
}

#[test]
fn mock_session_round_trips_exact_id_replies_and_fails_closed_on_unsupported_requests() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def recv():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)

init = recv()
assert init["method"] == "initialize"
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock-codex-home",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})
initialized = recv()
assert initialized["method"] == "initialized"

# 1. Send an unsupported server request; client must fail closed with -32601.
send({
    "id": 900,
    "method": "item/commandExecution/requestApproval",
    "params": {"threadId": "t1", "turnId": "u1", "itemId": "i1", "startedAtMs": 1},
})
rej = recv()
assert rej["id"] == 900
assert rej["error"]["code"] == -32601

# 2. Send a requestUserInput with string ID and two questions (choice + free text).
send({
    "id": "ui-req-42",
    "method": "item/tool/requestUserInput",
    "params": {
        "threadId": "thr_mock",
        "turnId": "turn_mock",
        "itemId": "call_mock",
        "isBlocking": True,
        "questions": [
            {
                "id": "strategy",
                "header": "Strategy",
                "question": "Pick rollout strategy",
                "isOther": False,
                "isSecret": False,
                "options": [
                    {"label": "Canary", "description": "10% first"},
                    {"label": "Full", "description": "100% now"},
                ],
            },
            {
                "id": "reason",
                "header": "Reason",
                "question": "Why?",
                "isOther": True,
                "isSecret": False,
                "options": [
                    {"label": "Scheduled", "description": "Planned release"},
                ],
            },
        ],
    },
})
reply = recv()
assert reply == {
    "id": "ui-req-42",
    "result": {
        "answers": {
            "strategy": {"answers": ["Canary"]},
            "reason": {"answers": ["user_note: Hotfix for outage"]},
        }
    },
}
send({
    "method": "serverRequest/resolved",
    "params": {"threadId": "thr_mock", "requestId": "ui-req-42"},
})
send({
    "method": "turn/completed",
    "params": {"threadId": "thr_mock", "turn": {"id": "turn_mock", "status": "completed"}},
})
# Wait for EOF on stdin for clean exit.
sys.stdin.read()
"#;

    let mut session = UserInputSession::connect(mock_python_command(script), Config::default())
        .expect("connect mock session");

    let ev1 = session
        .next_event(Duration::from_secs(5))
        .expect("rejected server request");
    assert_eq!(
        ev1,
        SessionEvent::RejectedServerRequest {
            id: RequestId::Integer(900),
            method: "item/commandExecution/requestApproval".into(),
        }
    );

    let ev2 = session
        .next_event(Duration::from_secs(5))
        .expect("user input event");
    let SessionEvent::UserInput(req) = ev2 else {
        panic!("expected SessionEvent::UserInput, got {ev2:?}");
    };
    assert_eq!(req.request_id(), &RequestId::String("ui-req-42".into()));

    let answers = BTreeMap::from([
        ("strategy".into(), QuestionAnswer::choice("Canary")),
        (
            "reason".into(),
            QuestionAnswer::free_text("Hotfix for outage"),
        ),
    ]);
    session
        .reply(req.request_id(), &answers)
        .expect("send exact-ID reply");

    let ev3 = session
        .next_event(Duration::from_secs(5))
        .expect("resolved notification");
    assert!(matches!(
        ev3,
        SessionEvent::Notification(ref n) if n.method == SERVER_REQUEST_RESOLVED_METHOD
    ));

    let ev4 = session
        .next_event(Duration::from_secs(5))
        .expect("turn completed notification");
    assert!(matches!(
        ev4,
        SessionEvent::Notification(ref n) if n.method == "turn/completed"
    ));

    let status = session.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected clean exit, got {status}");
}

struct LocalSseServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl LocalSseServer {
    fn start(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local SSE server");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let addr = listener.local_addr().expect("listener addr");
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
        let recorded_bodies = Arc::new(Mutex::new(Vec::new()));
        let unexpected_paths = Arc::new(Mutex::new(Vec::new()));

        let stop_bg = Arc::clone(&stop);
        let queue_bg = Arc::clone(&queue);
        let bodies_bg = Arc::clone(&recorded_bodies);
        let unexpected_bg = Arc::clone(&unexpected_paths);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        handle_http_request(
                            stream,
                            Arc::clone(&queue_bg),
                            Arc::clone(&bodies_bg),
                            Arc::clone(&unexpected_bg),
                        );
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            recorded_bodies,
            unexpected_paths,
            thread: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    fn chatgpt_base_url(&self) -> String {
        format!("http://{}/backend-api", self.addr)
    }

    fn recorded_bodies(&self) -> Vec<Value> {
        self.recorded_bodies.lock().unwrap().clone()
    }

    fn unexpected_paths(&self) -> Vec<String> {
        self.unexpected_paths.lock().unwrap().clone()
    }
}

impl Drop for LocalSseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_request(
    mut stream: std::net::TcpStream,
    queue: Arc<Mutex<VecDeque<String>>>,
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();

    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse::<usize>().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    if path != "/v1/responses" {
        unexpected_paths.lock().unwrap().push(path);
        let _ = stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        return;
    }

    if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
        recorded_bodies.lock().unwrap().push(parsed);
    }

    let Some(sse_body) = queue.lock().unwrap().pop_front() else {
        let _ = stream.write_all(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        return;
    };

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        sse_body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(sse_body.as_bytes());
    let _ = stream.flush();
}

fn sse_events(events: &[Value]) -> String {
    let mut out = String::new();
    for ev in events {
        out.push_str("data: ");
        out.push_str(&ev.to_string());
        out.push_str("\n\n");
    }
    out
}

fn sse_request_user_input(resp_id: &str, call_id: &str, questions: Value) -> String {
    let args = json!({ "questions": questions }).to_string();
    sse_events(&[
        json!({"type": "response.created", "response": {"id": resp_id}}),
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": "request_user_input",
                "arguments": args,
            }
        }),
        json!({"type": "response.completed", "response": {"id": resp_id, "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}),
    ])
}

fn sse_final_message(resp_id: &str, item_id: &str, text: &str) -> String {
    sse_events(&[
        json!({"type": "response.created", "response": {"id": resp_id}}),
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "id": item_id,
                "role": "assistant",
                "content": [{"type": "output_text", "text": text}],
            }
        }),
        json!({"type": "response.completed", "response": {"id": resp_id, "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}),
    ])
}

fn locate_codex_binary() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("codex");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn extract_function_call_output(body: &Value, call_id: &str) -> Option<Value> {
    let input = body.get("input")?.as_array()?;
    for item in input {
        if item.get("type").and_then(Value::as_str) == Some("function_call_output")
            && item.get("call_id").and_then(Value::as_str) == Some(call_id)
            && let Some(output_str) = item.get("output").and_then(Value::as_str)
            && let Ok(parsed) = serde_json::from_str::<Value>(output_str)
        {
            return Some(parsed);
        }
    }
    None
}

fn run_plan_turn_with_user_input(
    session: &mut UserInputSession,
    thread_id: &str,
    prompt: &str,
    cwd: &Path,
    answers: &BTreeMap<String, QuestionAnswer>,
) -> UserInputRequest {
    let turn_resp = session
        .request_raw(
            "turn/start",
            Some(json!({
                "threadId": thread_id,
                "cwd": cwd.to_string_lossy(),
                "input": [{"type": "text", "text": prompt, "text_elements": []}],
                "collaborationMode": {
                    "mode": "plan",
                    "settings": {
                        "model": "gpt-5.4",
                        "reasoning_effort": "medium",
                        "developer_instructions": null,
                    }
                }
            })),
        )
        .expect("turn/start");
    let turn_id = turn_resp["turn"]["id"]
        .as_str()
        .expect("turn.id")
        .to_owned();

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut captured: Option<UserInputRequest> = None;
    let mut saw_resolved = false;

    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for requestUserInput and turn/completed");
        match session.next_event(remaining).expect("read session event") {
            SessionEvent::UserInput(req) => {
                assert!(
                    captured.is_none(),
                    "expected single requestUserInput per turn, got second: {req:?}"
                );
                assert_eq!(req.thread_id, thread_id);
                assert_eq!(req.turn_id, turn_id);
                assert!(req.is_blocking);

                // Wrong exact ID must be rejected locally before replying with the real ID.
                let bogus_id = RequestId::String("wrong-user-input-id".into());
                assert!(matches!(
                    session.reply(&bogus_id, answers),
                    Err(UserInputError::UnknownRequestId(_))
                ));

                // Unlisted choice must be rejected locally without consuming the pending request.
                let bad_choice = BTreeMap::from([(
                    req.questions[0].id.clone(),
                    QuestionAnswer::choice("Unlisted Choice"),
                )]);
                assert!(matches!(
                    session.reply(req.request_id(), &bad_choice),
                    Err(UserInputError::InvalidChoice { .. })
                ));

                let reply = session
                    .reply(req.request_id(), answers)
                    .expect("send exact-ID user input reply");
                assert_eq!(reply.request_id, *req.request_id());

                // Duplicate reply to the same ID must be rejected.
                assert!(matches!(
                    session.reply(req.request_id(), answers),
                    Err(UserInputError::AlreadyResolved(_))
                ));

                captured = Some(*req);
            }
            SessionEvent::Notification(notif) => {
                if let Some(resolved) = parse_server_request_resolved(&notif).expect("parse resolved")
                    && captured
                        .as_ref()
                        .is_some_and(|r| r.request_id() == &resolved.request_id)
                {
                    saw_resolved = true;
                }
                if notif.method == "turn/completed"
                    && notif
                        .params
                        .as_ref()
                        .and_then(|p| p.pointer("/turn/id"))
                        .and_then(Value::as_str)
                        == Some(turn_id.as_str())
                {
                    break;
                }
            }
            SessionEvent::RejectedServerRequest { id, method } => {
                panic!("unexpected unsupported server request `{method}` (id {id})");
            }
        }
    }

    let request = captured.expect("provider must emit item/tool/requestUserInput");
    assert!(
        saw_resolved,
        "provider must emit serverRequest/resolved for exact request id {}",
        request.request_id()
    );
    request
}

#[test]
#[ignore = "requires installed Codex 0.179.0"]
fn real_isolated_codex_app_server_request_user_input_choice_and_free_text() {
    let codex_bin = locate_codex_binary().expect("codex binary must be on PATH");
    let codex_dir = codex_bin
        .parent()
        .expect("codex parent dir")
        .to_str()
        .expect("UTF-8 codex dir");
    let sanitized_path = format!("{codex_dir}:/usr/bin:/bin");

    let version_out = Command::new(&codex_bin)
        .env_clear()
        .env("PATH", &sanitized_path)
        .arg("--version")
        .output()
        .expect("run codex --version");
    assert!(version_out.status.success(), "codex --version failed");
    let version = String::from_utf8(version_out.stdout).expect("UTF-8 version");
    assert!(
        version.trim().ends_with(TARGET_CODEX_REVISION),
        "expected codex {TARGET_CODEX_REVISION}, got `{}`",
        version.trim()
    );

    let sandbox = TempDir::new("codex-user-input-real");
    let home_dir = sandbox.path().join("home");
    let codex_home = sandbox.path().join("codex-home");
    let project_dir = sandbox.path().join("project");
    let tmp_dir = sandbox.path().join("tmp");
    let xdg_config = sandbox.path().join("xdg/config");
    let xdg_cache = sandbox.path().join("xdg/cache");
    let xdg_data = sandbox.path().join("xdg/data");
    let xdg_state = sandbox.path().join("xdg/state");
    for d in [
        &home_dir,
        &codex_home,
        &project_dir,
        &tmp_dir,
        &xdg_config,
        &xdg_cache,
        &xdg_data,
        &xdg_state,
    ] {
        fs::create_dir_all(d).expect("create sandbox subdir");
    }

    let question_payload = json!([{
        "id": "confirm_path",
        "header": "Confirm",
        "question": "Proceed with the plan?",
        "options": [
            {"label": "Yes (Recommended)", "description": "Continue the current plan."},
            {"label": "No", "description": "Stop and revisit the approach."}
        ]
    }]);

    let server = LocalSseServer::start(vec![
        // Turn 1: answer with an exact offered choice.
        sse_request_user_input("resp_ui_choice_1", "call_ui_choice", question_payload.clone()),
        sse_final_message("resp_ui_choice_2", "msg_ui_choice", "choice received"),
        // Turn 2: answer with explicit free text (isOther is set true by Codex request_user_input).
        sse_request_user_input("resp_ui_free_1", "call_ui_free", question_payload),
        sse_final_message("resp_ui_free_2", "msg_ui_free", "free text received"),
    ]);

    let config_toml = format!(
        r#"
model = "gpt-5.4"
model_provider = "local"
check_for_update_on_startup = false
cli_auth_credentials_store = "ephemeral"
mcp_oauth_credentials_store = "file"
chatgpt_base_url = "{chatgpt_url}"

[features]
plugins = false

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
trace_exporter = "none"
metrics_exporter = "none"

[model_providers.local]
name = "Local Fake Responses"
base_url = "{base_url}"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
"#,
        chatgpt_url = server.chatgpt_base_url(),
        base_url = server.base_url(),
    );
    fs::write(codex_home.join("config.toml"), config_toml).expect("write isolated config.toml");

    let mut cmd = codex_stdio_command(&codex_bin);
    cmd.env_clear()
        .env("PATH", &sanitized_path)
        .env("HOME", &home_dir)
        .env("CODEX_HOME", &codex_home)
        .env("CODEX_SQLITE_HOME", &codex_home)
        .env("TMPDIR", &tmp_dir)
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_STATE_HOME", &xdg_state)
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("http_proxy", "http://127.0.0.1:1")
        .env("https_proxy", "http://127.0.0.1:1")
        .env("all_proxy", "http://127.0.0.1:1")
        .env("no_proxy", "127.0.0.1,localhost")
        .env("TOKIO_WORKER_THREADS", "2")
        .current_dir(&project_dir);

    let config = Config {
        capabilities: Some(InitializeCapabilities {
            experimental_api: true,
            ..InitializeCapabilities::default()
        }),
        timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(5),
        ..Config::default()
    };

    let mut session = UserInputSession::connect(cmd, config).expect("connect isolated codex");
    assert_eq!(
        fs::canonicalize(&session.initialize_response().codex_home).expect("canonicalize returned"),
        fs::canonicalize(&codex_home).expect("canonicalize expected"),
        "app-server must use isolated CODEX_HOME"
    );

    let started_thread = session
        .request_raw(
            "thread/start",
            Some(json!({
                "model": "gpt-5.4",
                "cwd": project_dir.to_string_lossy(),
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            })),
        )
        .expect("thread/start");
    let thread_id = started_thread["thread"]["id"]
        .as_str()
        .expect("thread.id")
        .to_owned();

    // 1. Exact offered choice reply.
    let choice_req = run_plan_turn_with_user_input(
        &mut session,
        &thread_id,
        "ask clarification for choice",
        &project_dir,
        &BTreeMap::from([(
            "confirm_path".to_string(),
            QuestionAnswer::choice("Yes (Recommended)"),
        )]),
    );
    assert_eq!(choice_req.item_id, "call_ui_choice");
    assert_eq!(choice_req.questions.len(), 1);
    assert_eq!(
        choice_req.questions[0].input_mode(),
        QuestionInputMode::ChoiceOrFreeText
    );

    // 2. Explicit free-text reply (distinguished via user_note: prefix).
    let free_req = run_plan_turn_with_user_input(
        &mut session,
        &thread_id,
        "ask clarification for free text",
        &project_dir,
        &BTreeMap::from([(
            "confirm_path".to_string(),
            QuestionAnswer::free_text("Use staged rollout instead"),
        )]),
    );
    assert_eq!(free_req.item_id, "call_ui_free");

    let status = session.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected clean exit, got {status}");
    assert!(
        server.unexpected_paths().is_empty(),
        "unexpected local HTTP requests: {:?}",
        server.unexpected_paths()
    );
    assert!(
        !codex_home.join("auth.json").exists(),
        "isolated mock run must not create auth.json"
    );

    // Verify Codex delivered the exact choice and free-text tool outputs back to the model.
    let bodies = server.recorded_bodies();
    let choice_output = bodies
        .iter()
        .find_map(|b| extract_function_call_output(b, "call_ui_choice"))
        .expect("second responses request must contain function_call_output for call_ui_choice");
    assert_eq!(
        choice_output,
        json!({
            "answers": {
                "confirm_path": {
                    "answers": ["Yes (Recommended)"]
                }
            }
        })
    );

    let free_output = bodies
        .iter()
        .find_map(|b| extract_function_call_output(b, "call_ui_free"))
        .expect("fourth responses request must contain function_call_output for call_ui_free");
    assert_eq!(
        free_output,
        json!({
            "answers": {
                "confirm_path": {
                    "answers": ["user_note: Use staged rollout instead"]
                }
            }
        })
    );
}
