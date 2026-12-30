use super::*;

#[test]
fn bot_context_is_sent_but_hidden_in_live_items_and_saved_turns() {
    let bot =
        "<bot_system_instructions>\nFollow the project conventions.\n</bot_system_instructions>";
    let mentions =
        "<mentioned_bots>\n<bot name=\"reviewer\">\nReview changes.\n</bot>\n</mentioned_bots>";
    let body = "<bot_system_instructions>\nUser-authored example.\n</bot_system_instructions>";
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());

    for (context, text) in [
        (bot.to_owned(), body),
        (mentions.to_owned(), body),
        (format!("{bot}\n\n{mentions}"), body),
        (bot.to_owned(), ""),
    ] {
        let (request, _) = protocol
            .command(
                1,
                Command::Send {
                    session: "thread".into(),
                    text: text.into(),
                    context: Some(context.clone()),
                    workspace_binding: None,
                    images: vec![std::sync::Arc::from(&[0_u8][..])],
                    model: None,
                    effort: None,
                    permissions: PermissionMode::Ask,
                    plan_mode: false,
                },
                Path::new("/workspace"),
            )
            .unwrap();
        let input = &request["params"]["input"];
        assert_eq!(input[0]["text"], context);
        assert_eq!(input[1]["text"], text);
        assert_eq!(input[2]["url"], "data:image/png;base64,AA==");

        let mut content = input.as_array().unwrap().clone();
        let suffix = if text.is_empty() {
            ""
        } else {
            "\nSecond text part."
        };
        if !suffix.is_empty() {
            content.push(json!({"type": "text", "text": suffix, "text_elements": []}));
        }
        let expected = format!("{text}{suffix}");
        let message = json!({"type": "userMessage", "id": "user", "content": content});
        let params = json!({"threadId": "thread", "turnId": "turn", "item": message});
        let mut events = Vec::new();
        protocol.notification("item/started", &params, &mut events);
        protocol.notification("item/completed", &params, &mut events);
        assert!(matches!(
            events.as_slice(),
            [Event::Item(_, started, false), Event::Item(_, completed, true)]
                if started.text == expected && completed.text == expected
        ));

        // A fresh protocol instance opening the thread has no record of the send.
        let saved_page = json!({"data": [{
            "id": "turn", "status": "completed", "items": [message]
        }]});
        let session = session(&json!({"id": "thread", "cwd": "/workspace"})).unwrap();
        let mut reopened = Protocol::default();
        let recent = reopened.reply(
            2,
            Reply::Recent(session),
            &saved_page,
            Path::new("/workspace"),
        );
        assert!(matches!(
            recent,
            Some(Event::SessionOpened(_, _, turns, _)) if turns[0].items[0].text == expected
        ));
        let older = reopened.reply(
            3,
            Reply::Older("thread".into()),
            &saved_page,
            Path::new("/workspace"),
        );
        assert!(matches!(
            older,
            Some(Event::Older(_, _, turns, _)) if turns[0].items[0].text == expected
        ));
    }
}

#[test]
fn preserves_bot_markup_without_a_separate_leading_context_part() {
    let markup = "<bot_system_instructions>\nExample.\n</bot_system_instructions>";
    let image = json!({"type": "image", "url": "data:image/png;base64,AA=="});
    for (content, expected) in [
        (
            json!([{"type": "text", "text": markup, "text_elements": []}]),
            markup.to_owned(),
        ),
        (
            json!([{"type": "text", "text": markup, "text_elements": []}, image]),
            markup.to_owned(),
        ),
        (
            json!([
                {"type": "text", "text": "Example:\n", "text_elements": []},
                {"type": "text", "text": markup, "text_elements": []}
            ]),
            format!("Example:\n{markup}"),
        ),
        (
            json!([{"type": "text", "text": format!("{markup}\nMy question"), "text_elements": []}]),
            format!("{markup}\nMy question"),
        ),
    ] {
        let message = json!({"type": "userMessage", "id": "user", "content": content});
        assert_eq!(item(&message).unwrap().text, expected);
    }
}

#[test]
fn identifies_commentary_in_live_messages_and_history() {
    let mut protocol = Protocol::default();
    let mut events = Vec::new();
    for (id, phase) in [("progress", "commentary"), ("answer", "final_answer")] {
        let message = json!({
            "type": "agentMessage", "id": id, "phase": phase, "text": id
        });
        let params = json!({"threadId": "s", "turnId": "t", "item": message});
        protocol.notification("item/started", &params, &mut events);
        protocol.notification(
            "item/agentMessage/delta",
            &json!({"threadId": "s", "turnId": "t", "itemId": id, "delta": id}),
            &mut events,
        );
        protocol.notification("item/completed", &params, &mut events);
        assert_eq!(
            item(&message).unwrap().kind,
            if id == "answer" {
                ItemKind::Message
            } else {
                ItemKind::Commentary
            }
        );
    }
    assert!(matches!(
        events.as_slice(),
        [Event::Item(_, started, false), Event::Delta(_, _, DeltaKind::Commentary, _),
         Event::Item(_, completed, true), Event::Item(_, answer, false),
         Event::Delta(_, _, DeltaKind::Message, _), Event::Item(_, _, true)]
            if started.kind == ItemKind::Commentary && completed.kind == ItemKind::Commentary
                && answer.kind == ItemKind::Message
    ));
}

#[test]
fn reads_codex_quota_windows_and_converts_usage_to_remaining() {
    let limits = rate_limits(&json!({"rateLimitsByLimitId": {"codex": {
        "primary": {"usedPercent": 60.5, "windowDurationMins": 300, "resetsAt": 12345},
        "secondary": {"usedPercent": 12, "windowDurationMins": 10080}
    }}}));
    assert_eq!(limits.len(), 2);
    assert_eq!(limits[0].remaining, 39.5);
    assert_eq!(limits[0].minutes, 300);
    assert_eq!(limits[0].resets_at, Some(12345));
    assert_eq!(limits[1].remaining, 88.0);
    assert!(rate_limits(&json!({"rateLimits": null})).is_empty());
}

#[test]
fn resume_uses_thread_resume_without_a_preflight_read() {
    let mut protocol = Protocol::default();
    let (request, reply) = protocol
        .command(7, Command::Resume("thread".into()), Path::new("/workspace"))
        .unwrap();

    assert_eq!(request["method"], "thread/resume");
    assert_eq!(request["params"]["threadId"], "thread");
    assert_eq!(request["params"]["cwd"], "/workspace");
    assert_eq!(request["params"]["excludeTurns"], true);
    assert!(matches!(reply, Some(Reply::Resume)));
}

#[test]
fn previous_workspace_does_not_receive_bot_home_access() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    let (request, _) = protocol.command(
        1,
        Command::Send {
            session: "thread".into(),
            text: "Hello".into(),
            context: None,
            workspace_binding: Some(("/new".into(), std::env::temp_dir())),
            images: Vec::new(),
            model: None,
            effort: None,
            permissions: crate::PermissionMode::Ask,
            plan_mode: false,
        },
        Path::new("/old"),
    ).unwrap();
    assert!(request["params"]["sandboxPolicy"].get("writableRoots").is_none());
}

#[test]
fn turn_start_applies_the_selected_permissions() {
    use crate::PermissionMode;

    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    for (permissions, approval, reviewer, sandbox) in [
        (PermissionMode::Ask, "on-request", "user", "workspaceWrite"),
        (
            PermissionMode::AutoReview,
            "on-request",
            "auto_review",
            "workspaceWrite",
        ),
        (
            PermissionMode::FullAccess,
            "never",
            "user",
            "dangerFullAccess",
        ),
    ] {
        let (request, _) = protocol
            .command(
                1,
                Command::Send {
                    session: "thread".into(),
                    text: "Hello".into(),
                    context: None,
                    workspace_binding: Some(("/workspace".into(), std::env::temp_dir())),
                    images: Vec::new(),
                    model: None,
                    effort: None,
                    permissions,
                    plan_mode: false,
                },
                Path::new("/workspace"),
            )
            .unwrap();
        let params = &request["params"];
        assert_eq!(params["approvalPolicy"], approval);
        assert_eq!(params["approvalsReviewer"], reviewer);
        assert_eq!(params["sandboxPolicy"]["type"], sandbox);
        if sandbox == "workspaceWrite" {
            assert_eq!(params["sandboxPolicy"]["networkAccess"], false);
            assert_eq!(
                params["sandboxPolicy"]["writableRoots"],
                serde_json::json!([std::env::temp_dir()])
            );
        } else {
            assert!(params["sandboxPolicy"].get("writableRoots").is_none());
        }
    }
}

#[test]
fn expired_approvals_invalidate_the_original_wire_request() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    let mut events = Vec::new();
    let params = json!({
        "threadId": "thread", "turnId": "turn", "itemId": "command", "command": "echo example",
    });
    assert!(
        protocol
            .server_request(
                1,
                json!("server-id"),
                "item/commandExecution/requestApproval",
                &params,
                &mut events,
            )
            .is_none()
    );
    let replies = protocol.expire_approvals(Instant::now() + APPROVAL_TIMEOUT, &mut events);
    assert_eq!(replies[0]["id"], "server-id");
    assert!(replies[0].get("result").is_none());
    assert!(matches!(events.last(), Some(Event::ApprovalExpired(1))));
    assert!(
        protocol
            .command(
                2,
                Command::Approve {
                    approval: 1,
                    decision: ApprovalDecision::Accept,
                },
                Path::new("/project")
            )
            .is_err()
    );
}

#[test]
fn failed_turn_keeps_the_diagnostic_and_resolves_pending_review() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    let mut events = Vec::new();
    let approval = json!({
        "threadId": "thread", "turnId": "turn", "itemId": "command", "command": "echo example",
    });
    protocol.server_request(
        1,
        json!(7),
        "item/commandExecution/requestApproval",
        &approval,
        &mut events,
    );
    events.clear();
    protocol.notification("turn/completed", &json!({
            "threadId": "thread",
            "turn": {"id":"turn", "status":"failed", "error":{"message":"tool connection lost"}, "items":[]},
        }), &mut events);
    assert!(matches!(events.as_slice(), [
            Event::ApprovalResolved(1),
            Event::Item(_, item, true),
            Event::TurnEnded(_, TurnStatus::Failed),
        ] if item.kind == ItemKind::Error && item.text == "tool connection lost"));
}

#[test]
fn line_counts_read_the_agent_patch_and_ignore_its_headers() {
    let change = json!({
        "path": "src/lib.rs", "kind": {"type": "update"},
        "diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n-old\n+new\n+++ prefix\n context\n\nMoved to: src/main.rs",
    });
    assert_eq!(
        line_changes(&change),
        Some(LineChanges {
            added: 2,
            removed: 1
        })
    );
    let change = json!({"path":"new.txt","kind":{"type":"add"},"diff":"one\ntwo\n"});
    assert_eq!(
        line_changes(&change),
        Some(LineChanges {
            added: 2,
            removed: 0
        })
    );
    let (paths, patch, stats) = changes(&json!([
        {"path":"new.txt","kind":{"type":"add"},"diff":"one\ntwo\n"},
        {"path":"old.txt","kind":{"type":"delete"},"diff":"bye\n"},
    ]));
    assert_eq!(
        paths,
        vec![PathBuf::from("new.txt"), PathBuf::from("old.txt")]
    );
    assert_eq!(
        stats,
        vec![
            Some(LineChanges {
                added: 2,
                removed: 0
            }),
            Some(LineChanges {
                added: 0,
                removed: 1
            }),
        ]
    );
    assert!(patch.contains("new.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"));
    assert!(patch.contains("old.txt\n@@ -1,1 +0,0 @@\n-bye\n"));
}

#[test]
fn turn_input_includes_png_as_an_image() {
    let img1: std::sync::Arc<[u8]> = std::sync::Arc::from(&[0x89, b'P', b'N', b'G'][..]);
    let img2: std::sync::Arc<[u8]> = std::sync::Arc::from(&[0_u8][..]);
    let input = turn_input("Describe this".into(), &[img1, img2.clone()]);
    assert_eq!(input[0]["text"], "Describe this");
    assert_eq!(input[1]["type"], "image");
    assert_eq!(input[1]["url"], "data:image/png;base64,iVBORw==");
    assert_eq!(input[2]["type"], "image");
    assert_eq!(turn_input(String::new(), &[img2]).len(), 1);
}

#[test]
fn p0_codex_commands_encode_plan_compact_review_rename_archive_and_fork() {
    let mut protocol = Protocol::default();
    let root = Path::new("/project");
    protocol.loaded.insert("t1".into());

    // Plan mode forces readOnly sandbox and prefixes plan instruction even for empty text.
    let (req, _) = protocol
        .command(
            1,
            Command::Send {
                session: "t1".into(),
                text: String::new(),
                context: None,
                workspace_binding: None,
                images: Vec::new(),
                model: None,
                effort: None,
                permissions: PermissionMode::FullAccess,
                plan_mode: true,
            },
            root,
        )
        .unwrap();
    assert_eq!(req["params"]["sandboxPolicy"]["type"], "readOnly");
    assert!(
        req["params"]["input"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Plan mode")
    );

    let (req, reply) = protocol
        .command(2, Command::Compact("t1".into()), root)
        .unwrap();
    assert_eq!(req["method"], "thread/compact/start");
    assert!(matches!(
        protocol.reply(2, reply.unwrap(), &json!({}), root),
        Some(Event::Acknowledged(2))
    ));

    let (req, reply) = protocol
        .command(
            3,
            Command::RenameSession {
                session: "t1".into(),
                title: "Renamed".into(),
            },
            root,
        )
        .unwrap();
    assert_eq!(req["method"], "thread/name/set");
    assert_eq!(req["params"]["name"], "Renamed");
    assert!(matches!(
        protocol.reply(3, reply.unwrap(), &json!({}), root),
        Some(Event::SessionTitle(s, Some(t))) if s == "t1" && t == "Renamed"
    ));

    let (req, reply) = protocol
        .command(
            4,
            Command::Review {
                session: "t1".into(),
                target: ReviewTarget::UncommittedChanges,
            },
            root,
        )
        .unwrap();
    assert_eq!(req["method"], "review/start");
    assert_eq!(req["params"]["target"]["type"], "uncommittedChanges");
    assert!(matches!(
        protocol.reply(4, reply.unwrap(), &json!({}), root),
        Some(Event::Acknowledged(4))
    ));

    let (req, _) = protocol
        .command(
            7,
            Command::Review {
                session: "t1".into(),
                target: ReviewTarget::BaseBranch("main".into()),
            },
            root,
        )
        .unwrap();
    assert_eq!(req["params"]["target"]["type"], "baseBranch");
    assert_eq!(req["params"]["target"]["branch"], "main");

    let (req, _) = protocol
        .command(
            8,
            Command::Review {
                session: "t1".into(),
                target: ReviewTarget::Custom("Focus on safety".into()),
            },
            root,
        )
        .unwrap();
    assert_eq!(req["params"]["target"]["type"], "custom");
    assert_eq!(req["params"]["target"]["instructions"], "Focus on safety");

    assert!(
        protocol
            .command(
                9,
                Command::Review {
                    session: "t1".into(),
                    target: ReviewTarget::BaseBranch("  ".into()),
                },
                root,
            )
            .is_err()
    );

    let (req, _) = protocol
        .command(5, Command::ForkSession("t1".into()), root)
        .unwrap();
    assert_eq!(req["method"], "thread/fork");

    let (req, reply) = protocol
        .command(6, Command::ArchiveSession("t1".into()), root)
        .unwrap();
    assert_eq!(req["method"], "thread/archive");
    assert!(matches!(
        protocol.reply(6, reply.unwrap(), &json!({}), root),
        Some(Event::SessionArchived(s)) if s == "t1"
    ));
    assert!(!protocol.loaded.contains("t1"));
}

#[test]
fn parses_review_mode_and_compaction_items_and_notifications() {
    let mut protocol = Protocol::default();
    let mut events = Vec::new();
    protocol.notification(
        "item/started",
        &json!({
            "threadId": "t1",
            "turnId": "turn-1",
            "item": {"id": "rev-1", "type": "enteredReviewMode", "review": "current changes"}
        }),
        &mut events,
    );
    protocol.notification(
        "item/completed",
        &json!({
            "threadId": "t1",
            "turnId": "turn-1",
            "item": {"id": "rev-2", "type": "exitedReviewMode", "review": "### Findings\nNo bugs."}
        }),
        &mut events,
    );
    protocol.notification(
        "item/completed",
        &json!({
            "threadId": "t1",
            "turnId": "turn-1",
            "item": {"id": "cmp-1", "type": "contextCompaction", "status": "completed"}
        }),
        &mut events,
    );
    protocol.notification(
        "thread/compacted",
        &json!({"threadId": "t1", "turnId": "turn-2"}),
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [
            Event::Item(_, entered, false),
            Event::Item(_, exited, true),
            Event::Item(_, compacted_item, true),
            Event::Item(compacted_turn, compacted_notif, true),
        ]
            if entered.kind == ItemKind::Commentary
                && entered.text == "current changes"
                && exited.kind == ItemKind::Message
                && exited.text.contains("No bugs.")
                && compacted_item.kind == ItemKind::Compaction
                && compacted_notif.kind == ItemKind::Compaction
                && compacted_turn.turn == "turn-2"
    ));
}

#[test]
fn skills_list_request_and_response_parse_nested_and_flat_entries() {
    let mut protocol = Protocol::default();
    let root = Path::new("/project");
    let (req, reply) = protocol.command(7, Command::Skills, root).unwrap();
    assert_eq!(req["method"], "skills/list");
    assert_eq!(req["params"]["cwds"][0], "/project");
    assert!(matches!(reply, Some(Reply::Skills)));

    let nested = json!({
        "data": [{
            "cwd": "/project",
            "skills": [
                {"name": "code-review", "shortDescription": "Review changes", "enabled": true},
                {"name": "disabled-skill", "description": "Skip me", "enabled": false},
                {"name": "CODE-REVIEW", "description": "Duplicate ignored"}
            ]
        }],
        "skills": [
            {"name": "$refactor", "description": "Refactor module"}
        ]
    });
    let Some(Event::Skills(7, list)) = protocol.reply(7, Reply::Skills, &nested, root) else {
        panic!("expected Skills event");
    };
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "code-review");
    assert_eq!(list[0].description, "Review changes");
    assert_eq!(list[1].name, "refactor");
    assert_eq!(list[1].description, "Refactor module");
}

#[test]
fn follow_up_uses_an_ephemeral_read_only_thread_and_denies_escalation() {
    let mut protocol = Protocol::default();
    let root = Path::new("/workspace");
    let (message, reply) = protocol
        .command(7, Command::NewReadOnlySession, root)
        .unwrap();
    assert_eq!(message["method"], "config/read");
    assert!(matches!(reply, Some(Reply::ReadOnlyConfig)));
    let config = json!({"config": {
        "mcp_servers": {"test": {"command": "configured", "enabled": true}},
        "plugins": {"example": {"enabled": true}}
    }});
    let start = Protocol::start_read_only(7, &config, root).unwrap();
    assert_eq!(start["method"], "thread/start");
    assert_eq!(start["params"]["sandbox"], "read-only");
    assert_eq!(start["params"]["approvalPolicy"], "never");
    assert_eq!(start["params"]["ephemeral"], true);
    assert_eq!(
        start["params"]["config"]["mcp_servers"]["test"]["enabled"],
        false
    );
    assert_eq!(
        start["params"]["config"]["plugins"]["example"]["enabled"],
        false
    );

    let mut opened = json!({
        "thread": {"id": "question", "cwd": root, "ephemeral": true},
        "approvalPolicy": "never", "sandbox": {"type": "workspaceWrite"}
    });
    assert!(
        protocol
            .reply(7, Reply::ReadOnlySession, &opened, root)
            .is_none()
    );
    opened["sandbox"]["type"] = json!("readOnly");
    assert!(matches!(
        protocol.reply(7, Reply::ReadOnlySession, &opened, root),
        Some(Event::SessionOpened(7, ..))
    ));

    let (turn, _) = protocol
        .command(
            8,
            Command::Send {
                session: "question".into(),
                text: "Why was this changed?".into(),
                context: None,
                workspace_binding: None,
                images: Vec::new(),
                model: None,
                effort: None,
                permissions: crate::PermissionMode::FullAccess,
                plan_mode: false,
            },
            root,
        )
        .unwrap();
    assert_eq!(
        turn["params"]["sandboxPolicy"],
        json!({"type": "readOnly", "networkAccess": false})
    );
    assert_eq!(turn["params"]["approvalPolicy"], "never");
    assert!(
        protocol
            .command(9, Command::ForkSession("question".into()), root)
            .is_err()
    );

    let mut events = Vec::new();
    let denied = protocol
        .server_request(
            1,
            json!(123),
            "item/permissions/requestApproval",
            &json!({"threadId": "question", "turnId": "turn", "itemId": "permissions"}),
            &mut events,
        )
        .unwrap();
    assert_eq!(denied["result"]["permissions"], json!({}));
    assert!(events.is_empty());
}

#[test]
fn command_execution_and_approval_extract_structured_metadata() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    let mut events = Vec::new();
    protocol.notification(
        "item/completed",
        &json!({
            "threadId": "thread",
            "turnId": "turn",
            "item": {
                "id": "cmd-1",
                "type": "commandExecution",
                "command": "cargo test -p winc-agent",
                "aggregatedOutput": "ok\n",
                "status": "failed",
                "cwd": "/workspace/sub",
                "exitCode": 101,
                "durationMs": 2450,
            }
        }),
        &mut events,
    );
    match events.pop().unwrap() {
        Event::Item(_, item, true) => {
            assert_eq!(item.kind, ItemKind::Test);
            assert_eq!(item.cwd.as_deref(), Some(Path::new("/workspace/sub")));
            assert_eq!(item.exit_code, Some(101));
            assert_eq!(item.duration_ms, Some(2450));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let approval = json!({
        "threadId": "thread",
        "turnId": "turn",
        "itemId": "cmd-1",
        "command": "curl https://example.com",
        "kind": "network",
        "cwd": "/workspace",
        "reason": "Fetch test fixture",
        "networkApprovalContext": {"host": "example.com"},
    });
    assert!(
        protocol
            .server_request(
                7,
                json!("req-7"),
                "item/commandExecution/requestApproval",
                &approval,
                &mut events,
            )
            .is_none()
    );
    match events.pop().unwrap() {
        Event::Approval(req) => {
            let cmd = req.command.expect("structured command approval");
            assert_eq!(cmd.command.as_deref(), Some("curl https://example.com"));
            assert_eq!(cmd.kind.as_deref(), Some("network"));
            assert_eq!(cmd.cwd.as_deref(), Some("/workspace"));
            assert_eq!(cmd.reason.as_deref(), Some("Fetch test fixture"));
            assert!(
                cmd.network
                    .as_deref()
                    .is_some_and(|n| n.contains("example.com"))
            );
            assert!(cmd.permissions.is_none());
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn codex_injects_context_as_separate_leading_input_without_mutating_user_text() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("t-mem".into());
    let ctx = "<bot_system_instructions>\n## Relevant\n- Prefer small traits.\n</bot_system_instructions>".to_owned();
    let (req, _) = protocol
        .command(
            1,
            Command::Send {
                session: "t-mem".into(),
                text: "Design a module".into(),
                context: Some(ctx.clone()),
                workspace_binding: None,
                images: Vec::new(),
                model: None,
                effort: None,
                permissions: PermissionMode::Ask,
                plan_mode: false,
            },
            Path::new("/workspace"),
        )
        .unwrap();
    let input = req["params"]["input"].as_array().unwrap();
    assert_eq!(input.len(), 2);
    assert_eq!(input[0]["text"], ctx);
    assert_eq!(input[1]["text"], "Design a module");
}

#[test]
fn parses_quota_exceeded_with_retry_hint() {
    let mut protocol = Protocol::default();
    protocol.loaded.insert("thread".into());
    let mut events = Vec::new();
    let error = json!({
        "code": "usage_limit_exceeded",
        "message": "You have hit your usage limit. Please try again at 4:09 AM."
    });
    assert_eq!(
        parse_turn_error(&error),
        FailureReason::QuotaExceeded {
            retry_at: Some("4:09 AM".into()),
        }
    );
    assert_eq!(parse_turn_error(&error).code(), "quota_exceeded");

    protocol.notification(
        "turn/completed",
        &json!({
            "threadId": "thread",
            "turn": {"id": "t1", "status": "failed", "error": error, "items": []},
        }),
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [
            Event::Item(_, item, true),
            Event::TurnEnded(_, TurnStatus::Failed),
        ] if item.kind == ItemKind::Error
            && item.status == "quota_exceeded"
            && item.output == "4:09 AM"
    ));

    let camel = json!({
        "codexErrorInfo": "usageLimitExceeded",
        "message": "Rate limited, try again at 2026-12-26T04:09:00Z."
    });
    assert_eq!(
        FailureReason::from_codex_error(&camel),
        FailureReason::QuotaExceeded {
            retry_at: Some("2026-12-26T04:09:00Z".into()),
        }
    );

    let snake_obj = json!({
        "codex_error_info": {"rate_limit_exceeded": {}},
        "message": "limit hit"
    });
    assert_eq!(
        parse_turn_error(&snake_obj),
        FailureReason::QuotaExceeded { retry_at: None }
    );
}

#[test]
fn parses_auth_required_errors() {
    assert_eq!(
        parse_turn_error(&json!({
            "code": "auth_required",
            "message": "Bearer sk-secret-token rejected"
        })),
        FailureReason::AuthRequired
    );
    assert_eq!(
        parse_turn_error(&json!({
            "codexErrorInfo": "unauthorized",
            "message": "Session expired"
        })),
        FailureReason::AuthRequired
    );
    assert_eq!(
        parse_turn_error(&json!({
            "message": "User is not logged in. Please sign in."
        })),
        FailureReason::AuthRequired
    );
    assert_eq!(FailureReason::AuthRequired.code(), "auth_required");
}

#[test]
fn unknown_and_rejected_errors_do_not_leak_raw_message() {
    let secret = "sk-live-super-secret-value-12345";
    let unknown = json!({
        "message": format!("upstream boom with token {secret}")
    });
    let reason = parse_turn_error(&unknown);
    assert_eq!(reason, FailureReason::Other);
    assert_eq!(reason.code(), "failed");
    assert!(!format!("{reason:?}").contains(secret));

    let rejected = json!({
        "code": -32602,
        "message": format!("bad params containing {secret}")
    });
    let reason = parse_turn_error(&rejected);
    assert_eq!(reason, FailureReason::Rejected(-32602));
    assert_eq!(reason.code(), "rejected");
    assert!(!format!("{reason:?}").contains(secret));

    // Unsafe or overly long retry_at hints are rejected.
    let unsafe_hint = json!({
        "code": "rate_limit",
        "message": "try again at sk-secret?token=abc"
    });
    assert_eq!(
        parse_turn_error(&unsafe_hint),
        FailureReason::QuotaExceeded { retry_at: None }
    );
}

#[test]
fn failure_reason_codes_are_stable() {
    assert_eq!(
        FailureReason::QuotaExceeded { retry_at: None }.code(),
        "quota_exceeded"
    );
    assert_eq!(
        FailureReason::QuotaExceeded {
            retry_at: Some("4:09 AM".into()),
        }
        .code(),
        "quota_exceeded"
    );
    assert_eq!(FailureReason::AuthRequired.code(), "auth_required");
    assert_eq!(
        FailureReason::ExecutableNotFound.code(),
        "executable_not_found"
    );
    assert_eq!(FailureReason::Rejected(-32000).code(), "rejected");
    assert_eq!(FailureReason::Other.code(), "failed");

    assert_eq!(
        Failure::ExecutableNotFound.reason(),
        FailureReason::ExecutableNotFound
    );
    assert_eq!(
        Failure::Rejected(-32602).reason(),
        FailureReason::Rejected(-32602)
    );
    assert_eq!(Failure::Timeout.reason(), FailureReason::Other);
}
