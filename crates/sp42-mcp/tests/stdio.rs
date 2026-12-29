//! Exercise MCP initialization and discovery through the shipping stdio transport.
//! No tool invocation, network access or configured credentials are required.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn list_tools(protocol: &'static str) -> Value {
    let mut server = Command::new(env!("CARGO_BIN_EXE_sp42-mcp"));
    server.env_clear();
    // Keep instrumented child processes in cargo-llvm-cov's output directory
    // without inheriting operator credentials from the parent test process.
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        server.env("LLVM_PROFILE_FILE", profile);
    }
    let mut child = server
        .env("SP42_INFERENCE_URL", "http://127.0.0.1:1/v1")
        .env("SP42_INFERENCE_MODELS", "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start MCP server");
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();

    // Read one reply before sending the next request. Closing stdin after
    // tools/list tells the server to shut down, including on assertion failure.
    let client = thread::spawn(move || {
        let mut reply = |id: u8| {
            let line = stdout.next().expect("MCP reply").expect("read stdout");
            let message: Value = serde_json::from_str(&line).expect("JSON-RPC response");
            assert_eq!(message["jsonrpc"], "2.0");
            assert_eq!(message["id"], id);
            assert!(message.get("error").is_none(), "{message}");
            message["result"].clone()
        };
        let initialize = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": protocol,
                "capabilities": {},
                "clientInfo": {"name": "contract-check", "version": "1"}
            }
        });
        writeln!(stdin, "{initialize}").expect("initialize");
        let info = reply(1);
        assert_eq!(info["protocolVersion"], protocol);
        assert_eq!(
            info["serverInfo"],
            json!({"name": "sp42-citation", "version": "0.1.0"})
        );
        assert_eq!(info["capabilities"], json!({"tools": {}}));
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
        writeln!(stdin, "{initialized}").expect("initialized");
        writeln!(stdin, "{list}").expect("list tools");
        reply(2)
    });

    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().expect("check MCP server") {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().expect("stop unresponsive MCP server");
            child.wait().expect("reap MCP server");
            panic!("MCP discovery timed out");
        }
        thread::sleep(Duration::from_millis(10));
    };
    let tools = client.join().expect("MCP client");
    assert!(status.success(), "MCP server exited with {status}");
    tools
}

// Keep prose editable while pinning the schema that clients use to build requests.
fn remove_descriptions(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("description").is_some_and(Value::is_string) {
                object.remove("description");
            }
            object.values_mut().for_each(remove_descriptions);
        }
        Value::Array(items) => items.iter_mut().for_each(remove_descriptions),
        _ => {}
    }
}

#[test]
fn tool_schemas_match_the_stdio_contract() {
    let result = list_tools("2025-11-25");
    for version in ["2024-11-05", "2025-03-26", "2025-06-18"] {
        assert_eq!(
            list_tools(version),
            result,
            "tools/list changed for {version}"
        );
    }
    let tools = result["tools"].as_array().expect("tools/list result");
    assert_eq!(tools.len(), 4);

    let schema = |name: &str| {
        let mut tool = tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("missing tool {name}"))
            .clone();
        remove_descriptions(&mut tool);
        let hints = if name == "probe_source" {
            json!({"readOnlyHint": true, "idempotentHint": true})
        } else {
            json!({"readOnlyHint": true})
        };
        assert_eq!(tool["annotations"], hints, "{name}");
        assert!(tool.get("outputSchema").is_none(), "{name}");
        let input = &mut tool["inputSchema"];
        assert_eq!(
            input["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        input
            .as_object_mut()
            .expect("input schema")
            .remove("$schema");
        input.take()
    };
    assert_eq!(
        schema("probe_source"),
        json!({
            "type": "object", "required": ["url"],
            "properties": {"url": {"type": "string"}}
        })
    );
    assert_eq!(
        schema("verify_claim"),
        json!({
            "type": "object", "required": ["claim", "source"],
            "properties": {"claim": {"type": "string"}, "source": {"$ref": "#/$defs/Source"}},
            "$defs": {"Source": {"oneOf": [
                {"type": "object", "required": ["type", "url"], "properties": {
                    "type": {"type": "string", "const": "url"}, "url": {"type": "string"}
                }},
                {"type": "object", "required": ["type", "text"], "properties": {
                    "type": {"type": "string", "const": "text"}, "text": {"type": "string"},
                    "retrieved_from": {"type": ["string", "null"]}
                }}
            ]}}
        })
    );
    assert_eq!(
        schema("verify_wikidata_statement"),
        json!({
            "type": "object", "required": ["entity", "property"],
            "properties": {
                "entity": {"type": "string"}, "property": {"type": "string"},
                "statement_id": {"type": ["string", "null"]}
            }
        })
    );
    assert_eq!(
        schema("verify_wikipedia_page"),
        json!({
            "type": "object", "required": ["title", "rev_id"],
            "properties": {
                "title": {"type": "string"},
                "rev_id": {"type": "integer", "format": "uint64", "minimum": 0},
                "wiki_id": {"type": ["string", "null"], "default": null},
                "parsoid_url": {"type": ["string", "null"], "default": null},
                "estimate_only": {"type": "boolean", "default": false},
                "max_use_sites": {
                    "type": ["integer", "null"], "format": "uint", "minimum": 0, "default": null
                }
            }
        })
    );
}
