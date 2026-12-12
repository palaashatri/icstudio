//! MCP `digital.simulate`: bounded four-state event summaries, truncation
//! flags, and the documented error codes.

use std::io::Cursor;
use std::path::PathBuf;

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};

fn server() -> McpServer {
    McpServer::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")), None)
}

fn serve(server: &McpServer, requests: &[String]) -> Vec<JsonValue> {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| parse(line).expect("response is JSON"))
        .collect()
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

fn structured(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful result: {response:?}"))
        .get("structuredContent")
        .expect("structured content")
}

fn error_code(response: &JsonValue) -> i64 {
    response
        .get("error")
        .expect("error response")
        .get("code")
        .expect("error code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

fn number(value: &JsonValue, key: &str) -> f64 {
    value
        .get(key)
        .unwrap_or_else(|| panic!("field '{key}': {value:?}"))
        .as_f64()
        .unwrap_or_else(|| panic!("field '{key}' is a number: {value:?}"))
}

#[test]
fn digital_simulate_returns_a_bounded_transition_summary() {
    let circuit = "circuit inverter\ninput a\noutput y\ngate g1 not y a\n";
    let arguments = format!(
        "{{\"circuit\":\"{}\",\"inputs\":{{\"a\":[[0,\"0\"],[1,\"1\"]]}}}}",
        escape(circuit)
    );
    let responses = serve(&server(), &[tool_call(1, "digital.simulate", &arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("circuit").unwrap().as_str(), Some("inverter"));
    // stopTime defaults to the last input event.
    assert_eq!(number(summary, "stopTime"), 1.0);
    assert_eq!(summary.get("netCount").unwrap().as_i64(), Some(2));
    assert_eq!(
        summary.get("netsTruncated").unwrap(),
        &JsonValue::Bool(false)
    );
    let nets = summary.get("nets").unwrap().as_array().unwrap();
    assert_eq!(nets.len(), 2);
    let y = nets
        .iter()
        .find(|entry| entry.get("net").unwrap().as_str() == Some("y"))
        .expect("net y is summarized");
    assert_eq!(y.get("count").unwrap().as_i64(), Some(2));
    assert_eq!(number(y, "first"), 0.0);
    assert_eq!(number(y, "last"), 1.0);
    assert_eq!(y.get("truncated").unwrap(), &JsonValue::Bool(false));
    let transitions = y.get("transitions").unwrap().as_array().unwrap();
    assert_eq!(transitions.len(), 2);
    assert_eq!(transitions[0].as_array().unwrap()[1].as_str(), Some("1"));
    assert_eq!(transitions[1].as_array().unwrap()[1].as_str(), Some("0"));
}

#[test]
fn digital_simulate_caps_nets_and_transitions_with_flags() {
    let mut circuit = String::from("circuit wide\ninput a\noutput y0\n");
    for index in 0..20 {
        circuit.push_str(&format!("gate g{index} buf y{index} a\n"));
    }
    circuit.push_str("end\n");
    let events: Vec<String> = (0..40)
        .map(|step| format!("[{},\"{}\"]", step, step % 2))
        .collect();
    let arguments = format!(
        "{{\"circuit\":\"{}\",\"inputs\":{{\"a\":[{}]}},\"stopTime\":100,\"maxEvents\":10000}}",
        escape(&circuit),
        events.join(",")
    );
    let responses = serve(&server(), &[tool_call(2, "digital.simulate", &arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("netsTruncated").unwrap(),
        &JsonValue::Bool(true)
    );
    let nets = summary.get("nets").unwrap().as_array().unwrap();
    assert_eq!(nets.len(), 16);
    // "a" is the first net in sorted order, then y0..y14.
    let y0 = &nets[1];
    assert_eq!(y0.get("net").unwrap().as_str(), Some("y0"));
    assert_eq!(y0.get("count").unwrap().as_i64(), Some(40));
    assert_eq!(y0.get("truncated").unwrap(), &JsonValue::Bool(true));
    assert_eq!(y0.get("transitions").unwrap().as_array().unwrap().len(), 32);
    // The summary times still describe the full waveform.
    assert_eq!(number(y0, "first"), 0.0);
    assert_eq!(number(y0, "last"), 39.0);
}

#[test]
fn digital_simulate_rejects_malformed_input() {
    let good = "circuit c\ninput a\noutput y\ngate g1 buf y a\n";
    let requests = [
        // Missing required circuit.
        "{}".to_string(),
        // Netlist referencing an unknown net.
        format!(
            "{{\"circuit\":\"{}\"}}",
            escape("circuit c\ninput a\ngate g1 buf y missing\n")
        ),
        // Unknown logic literal.
        format!(
            "{{\"circuit\":\"{}\",\"inputs\":{{\"a\":\"2\"}}}}",
            escape(good)
        ),
        // Event is not a [time, logic] pair.
        format!(
            "{{\"circuit\":\"{}\",\"inputs\":{{\"a\":[[0]]}}}}",
            escape(good)
        ),
        // Input names an undeclared net.
        format!(
            "{{\"circuit\":\"{}\",\"inputs\":{{\"b\":\"1\"}}}}",
            escape(good)
        ),
        // Negative stop time.
        format!("{{\"circuit\":\"{}\",\"stopTime\":-1}}", escape(good)),
        // Event cap out of range.
        format!("{{\"circuit\":\"{}\",\"maxEvents\":0}}", escape(good)),
    ];
    let calls: Vec<String> = requests
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "digital.simulate", arguments))
        .collect();
    let responses = serve(&server(), &calls);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "request {index}: {response:?}"
        );
    }
}

#[test]
fn digital_simulate_reports_an_exceeded_event_cap() {
    let circuit = "circuit divider\ninput clk\noutput q\ndff ff1 clk d q\ngate g1 not d q\n";
    let clock: Vec<String> = (0..20)
        .map(|step| format!("[{},\"{}\"]", step, step % 2))
        .collect();
    let arguments = format!(
        "{{\"circuit\":\"{}\",\"inputs\":{{\"clk\":[{}]}},\"stopTime\":100,\"maxEvents\":5}}",
        escape(circuit),
        clock.join(",")
    );
    let responses = serve(&server(), &[tool_call(30, "digital.simulate", &arguments)]);
    assert_eq!(error_code(&responses[0]), -32001, "{:?}", responses[0]);
    assert!(error_message(&responses[0]).contains("event cap"));
}
