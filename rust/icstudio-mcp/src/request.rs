//! One parsed JSON-RPC 2.0 request.
//!
//! Only top-level members are read for `jsonrpc`, `id`, `method`, and `params`.
//! Nested fields that look like these names are never mistaken for them.
//! Rust port of `dev.icstudio.mcp.JsonRpcRequest`.

use icstudio_platform::json::{JsonValue, Members, parse_top_level_members};
use icstudio_platform::text::trim;

/// One parsed JSON-RPC 2.0 request.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcRequest {
    /// The identifier exactly as it appeared in the request, or `None` for a notification.
    pub id: Option<String>,
    pub method: String,
    pub params: Members,
}

impl JsonRpcRequest {
    /// Parse one request line.
    pub fn parse(line: &str) -> Result<Self, String> {
        let members = parse_top_level_members(line).map_err(|e| e.0)?;
        for (key, _) in members.iter() {
            if !matches!(key, "jsonrpc" | "id" | "method" | "params") {
                return Err(format!("unsupported top-level JSON-RPC field '{key}'"));
            }
        }
        let version = required_string(&members, "jsonrpc")?;
        if version != "2.0" {
            return Err(format!("unsupported JSON-RPC version '{version}'"));
        }
        let method = required_string(&members, "method")?;
        let id = match members.get("id") {
            Some(member) => Some(validate_id(&member.raw)?),
            None => None,
        };
        let params = match members.get("params") {
            Some(member) => object_members(&member.value, &member.raw)?,
            None => Members::default(),
        };
        Ok(JsonRpcRequest { id, method, params })
    }
}

/// Reads a required string member of a parsed object.
pub fn required_string(object: &Members, key: &str) -> Result<String, String> {
    let member = object
        .get(key)
        .ok_or_else(|| format!("missing JSON string field '{key}'"))?;
    string_value(&member.value)
}

/// Reads a string value or rejects it.
pub fn string_value(value: &JsonValue) -> Result<String, String> {
    match value {
        JsonValue::String(text) => Ok(text.clone()),
        _ => Err("JSON value is not a string".to_string()),
    }
}

fn object_members(value: &JsonValue, raw: &str) -> Result<Members, String> {
    if !raw.starts_with('{') {
        return Err("JSON value is not an object".to_string());
    }
    let _ = value;
    parse_top_level_members(raw).map_err(|e| e.0)
}

fn validate_id(raw: &str) -> Result<String, String> {
    let trimmed = trim(raw);
    if trimmed.starts_with('"') {
        return Ok(trimmed.to_string());
    }
    if trimmed == "null"
        || trimmed.contains('.')
        || trimmed.contains('e')
        || trimmed.contains('E')
        || trimmed.parse::<i64>().is_err()
    {
        return Err("JSON-RPC id must be a string or integer".to_string());
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_level_fields_are_read_without_nested_confusion() {
        let request = JsonRpcRequest::parse(
            "{\"jsonrpc\":\"2.0\",\"params\":{\"id\":999,\"method\":\"tools/list\"},\"id\":77,\"method\":\"ping\"}",
        )
        .unwrap();
        assert_eq!(request.method, "ping");
        assert_eq!(request.id.as_deref(), Some("77"));
        assert!(request.params.contains_key("id"));
    }

    #[test]
    fn notification_has_no_id() {
        let request =
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}")
                .unwrap();
        assert_eq!(request.id, None);
    }

    #[test]
    fn duplicate_and_unknown_fields_are_rejected() {
        assert_eq!(
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"id\":1,\"id\":2,\"method\":\"ping\"}")
                .unwrap_err(),
            "duplicate JSON field 'id'"
        );
        assert_eq!(
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"unexpected\":true}")
                .unwrap_err(),
            "unsupported top-level JSON-RPC field 'unexpected'"
        );
    }

    #[test]
    fn ids_must_be_strings_or_integers() {
        assert!(
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"id\":1.5,\"method\":\"ping\"}").is_err()
        );
        assert!(
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"ping\"}").is_err()
        );
        assert_eq!(
            JsonRpcRequest::parse("{\"jsonrpc\":\"2.0\",\"id\":\"abc\",\"method\":\"ping\"}")
                .unwrap()
                .id
                .as_deref(),
            Some("\"abc\"")
        );
    }
}
