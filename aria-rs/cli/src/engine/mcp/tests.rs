use super::*;

#[test]
fn builds_valid_jsonrpc_mcp_requests() {
    let req = format_jsonrpc_request(7, "tools/call", json!({"name": "ping"}));
    assert_eq!(req["jsonrpc"], "2.0");
    assert_eq!(req["id"], 7);
    assert_eq!(req["method"], "tools/call");
    assert_eq!(req["params"]["name"], "ping");
}

#[test]
fn loads_mcp_server_configs_from_workspace_mcp_json() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".mcp.json"),
        r#"{
                "mcpServers": {
                    "erp-service": {
                        "command": "erp-service-mcp",
                        "args": ["--stdio"],
                        "env": { "WAREHOUSE_ERP_BASE_URL": "https://erp.example.com" }
                    }
                }
            }"#,
    )
    .unwrap();
    assert!(load_mcp_server_configs(dir.path()).is_empty());
    let cfgs = crate::engine::trust::with_trust_workspace_config(true, || {
        load_mcp_server_configs(dir.path())
    });
    assert!(cfgs.iter().any(|c| {
        c.name == "erp-service"
            && c.command == "erp-service-mcp"
            && c.args == vec!["--stdio"]
            && c.env.get("WAREHOUSE_ERP_BASE_URL").map(String::as_str)
                == Some("https://erp.example.com")
    }));
}

#[test]
fn discovers_sibling_ecosystem_servers_and_writes_mcp_json() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("aria-code");
    let erp = root
        .path()
        .join("erp-service")
        .join("src")
        .join("erp_service");
    let fin = root
        .path()
        .join("financial-service")
        .join("src")
        .join("arthera_finance");
    let hc = root
        .path()
        .join("healthcare-service")
        .join("src")
        .join("aria_healthcare");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&erp).unwrap();
    fs::create_dir_all(&fin).unwrap();
    fs::create_dir_all(&hc).unwrap();
    fs::write(erp.join("mcp_server.py"), "# stub").unwrap();
    fs::write(fin.join("server.py"), "# stub").unwrap();
    fs::write(fin.join("trading_server.py"), "# stub").unwrap();
    fs::write(hc.join("server.py"), "# stub").unwrap();

    let found = discover_ecosystem_mcp_servers(&ws);
    assert_eq!(found.len(), 4);
    assert!(found.iter().any(|c| c.name == "erp-service"));
    assert!(found.iter().any(|c| c.name == "arthera-finance"));
    assert!(found.iter().any(|c| c.name == "arthera-trading"));
    assert!(found.iter().any(|c| c.name == "aria-healthcare"));
    assert_eq!(write_workspace_mcp_json(&ws, &found).unwrap(), 4);

    let reloaded =
        crate::engine::trust::with_trust_workspace_config(true, || load_mcp_server_configs(&ws));
    assert!(reloaded.iter().any(|c| c.name == "erp-service"));
    assert!(reloaded.iter().any(|c| c.name == "arthera-finance"));
    assert!(reloaded.iter().any(|c| c.name == "aria-healthcare"));
}

#[test]
fn discovers_isolated_venv_python_for_ecosystem_services() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("aria-code");
    fs::create_dir_all(&ws).unwrap();

    for (dir, pkg, file) in [
        ("erp-service", "erp_service", "mcp_server.py"),
        ("financial-service", "arthera_finance", "server.py"),
        ("financial-service", "arthera_finance", "trading_server.py"),
        ("arthera-doc-studio", "arthera_doc_studio", "server.py"),
        ("career-service", "arthera_career", "server.py"),
        ("healthcare-service", "aria_healthcare", "server.py"),
    ] {
        let svc = root.path().join(dir);
        let py_dir = svc.join(".venv").join("bin");
        let pkg_dir = svc.join("src").join(pkg);
        fs::create_dir_all(&py_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(py_dir.join("python"), "#!/bin/sh\n").unwrap();
        fs::write(pkg_dir.join(file), "# stub").unwrap();
    }

    let found = discover_ecosystem_mcp_servers(&ws);
    assert_eq!(found.len(), 6);
    assert!(found.iter().any(|c| c.name == "arthera-doc-studio"));
    assert!(found.iter().any(|c| c.name == "arthera-career"));
    for cfg in &found {
        assert_eq!(cfg.args.first().map(String::as_str), Some("-I"));
        assert_eq!(cfg.args.get(1).map(String::as_str), Some("-m"));
        assert!(!cfg.env.contains_key("FINANCIAL_SERVICE_NETWORK"));
        assert!(!cfg.env.contains_key("FINANCIAL_SERVICE_BROKERS_ENABLED"));
    }
}

#[test]
fn stdio_client_and_registry_end_to_end_with_mock_mcp_server() {
    let py = if Command::new("python3").arg("--version").output().is_ok() {
        "python3"
    } else if Command::new("python").arg("--version").output().is_ok() {
        "python"
    } else {
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let server_script = dir.path().join("mock_mcp.py");
    fs::write(
            &server_script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    method = req.get("method")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2024-11-05", "capabilities": {}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"tools": [
            {"name": "echo.ping", "description": "Echo tool", "inputSchema": {"type": "object", "properties": {"msg": {"type": "string"}}}, "annotations": {"readOnlyHint": True, "destructiveHint": False, "idempotentHint": True}},
            {"name": "order.create", "description": "Create order", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": False, "destructiveHint": True}}
        ]}}
    elif method == "tools/call":
        args = req.get("params", {}).get("arguments", {})
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": f"pong:{args.get('msg', '')}"}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "unknown"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

    let good_cfg = McpServerConfig {
        name: "demo-srv".into(),
        command: py.into(),
        args: vec![server_script.to_string_lossy().into_owned()],
        env: HashMap::new(),
    };
    let bad_cfg = McpServerConfig {
        name: "missing-srv".into(),
        command: "__nonexistent_mcp_binary_aria__".into(),
        args: Vec::new(),
        env: HashMap::new(),
    };

    assert_eq!(
        write_workspace_mcp_json(dir.path(), &[good_cfg.clone(), bad_cfg.clone()]).unwrap(),
        2
    );

    let health = crate::engine::trust::with_trust_workspace_config(true, || {
        probe_workspace_mcp_servers(dir.path())
    });
    assert_eq!(health.len(), 2);
    let good_h = health.iter().find(|h| h.name == "demo-srv").unwrap();
    assert!(good_h.connected);
    assert_eq!(good_h.tool_count, 2);
    assert_eq!(good_h.read_only_count, 1);
    assert_eq!(good_h.tool_names, vec!["echo.ping", "order.create"]);
    assert!(good_h.error.is_none());

    let bad_h = health.iter().find(|h| h.name == "missing-srv").unwrap();
    assert!(!bad_h.connected);
    assert!(bad_h.error.is_some());

    let mut reg = crate::engine::trust::with_trust_workspace_config(true, || {
        McpRegistry::load_from_workspace(dir.path())
    });
    assert_eq!(reg.statuses().len(), 2);
    assert_eq!(reg.tool_schemas().len(), 2);
    assert!(reg.is_tool_read_only("mcp__demo_srv__echo_ping"));
    assert!(!reg.is_tool_read_only("mcp__demo_srv__order_create"));
    assert_eq!(
        reg.tool_annotations("mcp__demo_srv__echo_ping"),
        Some(&McpToolAnnotations {
            read_only: true,
            destructive: false,
            idempotent: true,
        })
    );
    let call = reg
        .call_tool("mcp__demo_srv__echo_ping", json!({"msg": "hello"}))
        .unwrap();
    assert_eq!(call["ok"], true);
    assert_eq!(call["data"]["content"][0]["text"], "pong:hello");
}

#[test]
fn builds_uvx_ecosystem_configs_without_hardcoded_finance_env() {
    let cfgs = ecosystem_uvx_mcp_configs();
    assert_eq!(cfgs.len(), 3);
    for cfg in &cfgs {
        assert_eq!(cfg.command, "uvx");
        assert!(cfg.env.is_empty());
    }
    assert!(cfgs.iter().any(|c| c.name == "arthera-finance"));
    assert!(cfgs.iter().any(|c| c.name == "aria-healthcare"));
    assert!(cfgs.iter().any(|c| c.name == "erp-service"));
}

#[test]
fn discovers_creative_media_plugin_alongside_sibling_services() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("aria-code");
    fs::create_dir_all(&ws).unwrap();
    let creative_mcp = dir
        .path()
        .join("aria-plugins")
        .join("plugins")
        .join("creative-media")
        .join("python")
        .join("aria_creative")
        .join("mcp_server.py");
    fs::create_dir_all(creative_mcp.parent().unwrap()).unwrap();
    fs::write(&creative_mcp, "# stub\n").unwrap();

    let found = discover_ecosystem_mcp_servers(&ws);
    let creative = found
        .iter()
        .find(|c| c.name == "aria-creative-media")
        .expect("aria-creative-media should be discovered");
    assert_eq!(creative.args, vec!["-m", "aria_creative.mcp_server"]);
    assert!(creative.env.contains_key("PYTHONPATH"));
}

#[test]
fn parses_remote_streamable_http_mcp_config_and_sse_body() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".mcp.json"),
        r#"{
              "mcpServers": {
                "arthera-finance-remote": {
                  "url": "https://finance.arthera.dev/mcp",
                  "headers": { "Authorization": "Bearer test-token" }
                }
              }
            }"#,
    )
    .unwrap();
    let configs = crate::engine::trust::with_trust_workspace_config(true, || {
        load_mcp_server_configs(dir.path())
    });
    let remote = configs
        .iter()
        .find(|c| c.name == "arthera-finance-remote")
        .expect("remote HTTP MCP server should load");
    assert!(is_remote_http_url(&remote.command));
    assert_eq!(remote.command, "https://finance.arthera.dev/mcp");
    assert_eq!(
        remote
            .env
            .get("MCP_HEADER:Authorization")
            .map(String::as_str),
        Some("Bearer test-token")
    );

    let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"financial_dcf_valuation\"}]}}\n\n";
    let parsed = parse_http_jsonrpc_body(sse, 2).unwrap();
    assert_eq!(
        parsed["tools"][0]["name"].as_str(),
        Some("financial_dcf_valuation")
    );
}

#[test]
fn discovers_financial_service_inside_workspace_services_dir() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("aria-code");
    let fin_server = ws
        .join("services")
        .join("financial-service")
        .join("src")
        .join("arthera_finance")
        .join("server.py");
    fs::create_dir_all(fin_server.parent().unwrap()).unwrap();
    fs::write(&fin_server, "# stub\n").unwrap();

    let found = discover_ecosystem_mcp_servers(&ws);
    assert!(
        found.iter().any(|c| c.name == "arthera-finance"),
        "services/financial-service should be auto-discovered"
    );
}

#[test]
fn on_demand_registry_connects_lazily_when_requested() {
    let cfg = McpServerConfig {
        name: "lazy-demo".into(),
        command: "nonexistent-mcp-bin".into(),
        args: vec![],
        env: HashMap::new(),
    };
    let mut reg = McpRegistry::load_on_demand_from_configs(&[cfg]);
    assert_eq!(reg.connected_count(), 0);
    assert_eq!(reg.statuses().len(), 1);
    assert!(!reg.statuses()[0].connected);
    let err = reg.ensure_server_connected("lazy-demo").unwrap_err();
    assert!(err.contains("Failed to spawn MCP server"));
}

#[test]
fn mcp_json_on_demand_flag_defers_startup_and_discovers_erp_logistics() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join(".mcp.json"),
        r#"{"mcpServers":{"deferred":{"command":"nonexistent-mcp","onDemand":true}}}"#,
    )
    .unwrap();
    let cfgs =
        crate::engine::trust::with_trust_workspace_config(true, || load_mcp_server_configs(ws));
    assert_eq!(cfgs.len(), 1);
    assert!(is_on_demand_cfg(&cfgs[0]));
    let reg = McpRegistry::load_from_configs(&cfgs);
    assert_eq!(reg.connected_count(), 0);
    assert_eq!(reg.statuses().len(), 1);
    assert!(reg.statuses()[0].error.is_none());

    let logistics_py = ws
        .join("services")
        .join("aria-bots")
        .join("src")
        .join("aria_bots")
        .join("erp_logistics.py");
    fs::create_dir_all(logistics_py.parent().unwrap()).unwrap();
    fs::write(&logistics_py, "# stub\n").unwrap();
    let found = discover_ecosystem_mcp_servers(ws);
    assert!(found.iter().any(|c| c.name == "aria-logistics"));
}

/// Read one HTTP/1.1 request, including its body, before the test server replies.
/// A short read leaves bytes buffered; Windows then RSTs the socket on close and
/// the client observes an empty, unparseable response body.
fn read_http_request(stream: &mut std::net::TcpStream) -> bool {
    use std::io::Read;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => return false,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return false;
            }
            Err(_) => return false,
        }
        if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buf[..header_end]);
            let mut len = 0usize;
            for line in headers.split("\r\n") {
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            if buf.len() >= header_end + 4 + len {
                return !headers.is_empty();
            }
        }
        if buf.len() > 1_048_576 {
            return false;
        }
    }
}

#[test]
fn http_client_retries_transient_503_and_connects() {
    use std::io::Write;
    use std::net::{Shutdown, TcpListener};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let done_srv = Arc::clone(&done);
    let handle = std::thread::spawn(move || {
        let mut idx = 0usize;
        while !done_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Windows resets a socket that is closed with an unread
                    // request still buffered, and that drops the response body.
                    // Read the full request before answering, and ignore accepts
                    // that never deliver one so they cannot consume the 200.
                    if !read_http_request(&mut stream) {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let resp = if idx == 0 {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                    } else if idx == 1 {
                        let body =
                            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05"}}"#;
                        format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                    } else {
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    };
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Both);
                    idx += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let url = format!("http://{addr}/mcp");
    let client = McpHttpClient::connect(&url, &HashMap::new());
    done.store(true, Ordering::Relaxed);
    assert!(
        client.is_ok(),
        "expected retry to succeed: {:?}",
        client.err()
    );
    let _ = handle.join();
}

#[test]
fn mcp_schema_config_loads_settings_and_selects_lazy_vs_eager() {
    let dir = tempfile::tempdir().unwrap();
    let def = McpSchemaConfig::load(dir.path());
    assert_eq!(def.schema_mode, McpSchemaMode::Auto);
    assert_eq!(def.lazy_schema_threshold, DEFAULT_LAZY_SCHEMA_THRESHOLD);
    assert!(!def.should_use_lazy(12));
    assert!(def.should_use_lazy(13));

    let aria_dir = dir.path().join(".aria");
    fs::create_dir_all(&aria_dir).unwrap();
    fs::write(
        aria_dir.join("settings.json"),
        r#"{"mcp":{"schemaMode":"lazy","lazySchemaThreshold":4}}"#,
    )
    .unwrap();
    let lazy_cfg = McpSchemaConfig::load(dir.path());
    assert_eq!(lazy_cfg.schema_mode, McpSchemaMode::Lazy);
    assert_eq!(lazy_cfg.lazy_schema_threshold, 4);
    assert!(!lazy_cfg.should_use_lazy(0));
    assert!(lazy_cfg.should_use_lazy(1));

    fs::write(
        aria_dir.join("settings.local.json"),
        r#"{"mcp":{"schemaMode":"eager"}}"#,
    )
    .unwrap();
    let eager_cfg = McpSchemaConfig::load(dir.path());
    assert_eq!(eager_cfg.schema_mode, McpSchemaMode::Eager);
    assert!(!eager_cfg.should_use_lazy(100));

    fs::write(
        aria_dir.join("settings.local.json"),
        r#"{"mcp":{"schemaMode":"auto","lazySchemaThreshold":3}}"#,
    )
    .unwrap();
    let auto_cfg = McpSchemaConfig::load(dir.path());
    assert_eq!(auto_cfg.schema_mode, McpSchemaMode::Auto);
    assert!(!auto_cfg.should_use_lazy(3));
    assert!(auto_cfg.should_use_lazy(4));
}

#[test]
fn mcp_registry_lazy_mode_compact_catalog_and_on_demand_hydration() {
    let mut entries: Vec<(&str, &str, &str, Value)> = Vec::new();
    let names = [
        ("alpha", "get_invoice", "Fetch an invoice by ID"),
        ("alpha", "list_invoices", "List recent invoices"),
        ("alpha", "create_invoice", "Create a new invoice"),
        ("alpha", "void_invoice", "Void an existing invoice"),
        ("alpha", "get_customer", "Lookup customer profile"),
        ("alpha", "list_customers", "List customers"),
        ("alpha", "get_ledger", "Read ledger entries"),
        ("beta", "sync_orders", "Synchronize pending orders"),
        ("beta", "get_shipment", "Inspect shipment tracking"),
        ("beta", "list_warehouses", "List warehouse locations"),
        ("beta", "check_stock", "Check inventory stock levels"),
        ("beta", "forecast_demand", "Forecast SKU demand"),
        ("beta", "run_audit", "Run full warehouse audit"),
        ("beta", "export_csv", "Export dataset to CSV"),
    ];
    for (srv, tool, desc) in names {
        entries.push((
            srv,
            tool,
            desc,
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ));
    }
    let reg = McpRegistry::from_test_tools(&entries);
    assert_eq!(reg.tool_count(), 14);

    let auto_cfg = McpSchemaConfig::default();
    let mut hydrated = HashSet::new();
    let initial = reg.active_tool_schemas(auto_cfg, &hydrated);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["function"]["name"], DESCRIBE_MCP_TOOLS_NAME);

    let catalog = reg.compact_catalog_prompt(&hydrated);
    assert!(catalog.contains("[MCP Tool Catalog]"));
    assert!(catalog.contains("mcp__alpha__get_invoice"));
    assert!(catalog.contains("mcp__beta__sync_orders"));

    let res = reg.describe_tools(&json!({"query": "invoice", "limit": 2}), &mut hydrated);
    assert_eq!(res["ok"], true);
    assert_eq!(res["matched"], 2);
    assert_eq!(hydrated.len(), 2);

    let after_query = reg.active_tool_schemas(auto_cfg, &hydrated);
    assert_eq!(after_query.len(), 3);
    assert!(after_query
        .iter()
        .any(|s| s["function"]["name"] == "mcp__alpha__get_invoice"));

    let res_exact =
        reg.describe_tools(&json!({"names": ["mcp__beta__sync_orders"]}), &mut hydrated);
    assert_eq!(res_exact["matched"], 1);
    assert!(hydrated.contains("mcp__beta__sync_orders"));

    let eager_cfg = McpSchemaConfig {
        schema_mode: McpSchemaMode::Eager,
        lazy_schema_threshold: 12,
    };
    let eager_schemas = reg.active_tool_schemas(eager_cfg, &HashSet::new());
    assert_eq!(eager_schemas.len(), 14);
    assert!(!eager_schemas
        .iter()
        .any(|s| s["function"]["name"] == DESCRIBE_MCP_TOOLS_NAME));
}

#[test]
fn mcp_progress_notification_parsing_and_protocol_event_formatting() {
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {
            "progressToken": "tok-42",
            "progress": 4,
            "total": 10,
            "message": "Indexing workspace"
        }
    });
    let parsed = parse_progress_notification(&notif).unwrap();
    assert_eq!(parsed.progress_token, "tok-42");
    assert_eq!(parsed.progress, 4.0);
    assert_eq!(parsed.total, Some(10.0));
    assert_eq!(parsed.message.as_deref(), Some("Indexing workspace"));

    let numeric_notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": { "progressToken": 99, "progress": 2 }
    });
    let parsed_num = parse_progress_notification(&numeric_notif).unwrap();
    assert_eq!(parsed_num.progress_token, "99");
    assert_eq!(parsed_num.total, None);

    let unrelated = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert!(parse_progress_notification(&unrelated).is_none());

    let ev = McpProgressEvent {
        server: "demo".into(),
        tool: "mcp__demo__index".into(),
        progress_token: "tok-42".into(),
        progress: 4.0,
        total: Some(10.0),
        message: Some("Indexing workspace".into()),
    };
    assert_eq!(ev.percent(), Some(40));
    assert_eq!(ev.format_summary(), "40% (4/10) Indexing workspace");
    let proto = ev.to_protocol_event(Some("turn-1"));
    assert_eq!(proto["type"], "mcp.progress");
    assert_eq!(proto["turn_id"], "turn-1");
    assert_eq!(proto["tool"], "mcp__demo__index");
    assert_eq!(proto["percent"], 40);
}

#[test]
fn http_sse_body_streams_progress_notifications_before_result() {
    let sse = concat!(
        "event: message\n",
        r#"data: {"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"tok-other","progress":1,"total":5,"message":"ignore me"}}"#,
        "\n\n",
        "event: message\n",
        r#"data: {"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"tok-1","progress":2,"total":4,"message":"Halfway"}}"#,
        "\n\n",
        "event: message\n",
        r#"data: {"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"done"}]}}"#,
        "\n\n"
    );
    let mut updates = Vec::new();
    let res = parse_http_jsonrpc_body_with_progress(sse, 7, Some("tok-1"), |u| {
        updates.push(u);
    })
    .unwrap();
    assert_eq!(res["content"][0]["text"], "done");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].progress_token, "tok-1");
    assert_eq!(updates[0].progress, 2.0);
    assert_eq!(updates[0].total, Some(4.0));
    assert_eq!(updates[0].message.as_deref(), Some("Halfway"));
}

#[test]
fn stdio_client_and_registry_emit_progress_notifications_end_to_end() {
    let py = if Command::new("python3").arg("--version").output().is_ok() {
        "python3"
    } else if Command::new("python").arg("--version").output().is_ok() {
        "python"
    } else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("mock_progress_mcp.py");
    fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method", "")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05"}}
        print(json.dumps(resp), flush=True)
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"tools": [
            {"name": "slow_job", "description": "Long running task", "inputSchema": {"type": "object"}}
        ]}}
        print(json.dumps(resp), flush=True)
    elif method == "tools/call":
        params = msg.get("params") or {}
        tok = (params.get("_meta") or {}).get("progressToken", "missing")
        for step, label in [(1, "Scanning"), (2, "Finalizing")]:
            notif = {
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {"progressToken": tok, "progress": step, "total": 2, "message": label}
            }
            print(json.dumps(notif), flush=True)
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "completed"}]}}
        print(json.dumps(resp), flush=True)
"#,
        )
        .unwrap();
    let cfg = McpServerConfig {
        name: "progress-srv".into(),
        command: py.into(),
        args: vec![script.to_string_lossy().into_owned()],
        env: HashMap::new(),
    };
    let mut reg = McpRegistry::load_from_configs(&[cfg]);
    let captured = Arc::new(Mutex::new(Vec::<McpProgressEvent>::new()));
    let sink_buf = Arc::clone(&captured);
    let out = with_progress_sink(
        Arc::new(move |ev| {
            sink_buf.lock().unwrap().push(ev.clone());
        }),
        || reg.call_tool("mcp__progress_srv__slow_job", json!({})),
    )
    .unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["data"]["content"][0]["text"], "completed");
    let events = captured.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].tool, "mcp__progress_srv__slow_job");
    assert_eq!(events[0].percent(), Some(50));
    assert_eq!(events[0].message.as_deref(), Some("Scanning"));
    assert_eq!(events[1].percent(), Some(100));
    assert_eq!(events[1].message.as_deref(), Some("Finalizing"));
}
