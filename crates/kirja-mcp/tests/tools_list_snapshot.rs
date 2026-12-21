//! Contract snapshot of `tools/list` for each permission mode.
//!
//! MCP clients (Claude, Cursor, Glama, ...) build their calls from these names and input
//! schemas, so any change to them must be deliberate. When a change is intended, regenerate
//! the files and review the diff:
//!
//! ```sh
//! UPDATE_SNAPSHOTS=1 cargo test -p kirja-mcp --test tools_list_snapshot
//! ```

mod common;

use std::path::PathBuf;

use common::{rpc, Fixture, Mode};
use serde_json::{json, Value};

fn snapshot_path(mode: Mode) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("tools_list.{}.json", mode.slug()))
}

/// Path-dependent text (the temp dir) would make snapshots unstable, so the
/// `--allow-dir` directory is replaced with a placeholder.
fn normalize(value: Value, fx: &Fixture) -> String {
    let raw = serde_json::to_string_pretty(&value).unwrap();
    let allowed = fx.allowed.display().to_string();
    let escaped = serde_json::to_string(&allowed).unwrap();
    let escaped = &escaped[1..escaped.len() - 1];
    format!("{}\n", raw.replace(escaped, "<ALLOWED_DIR>"))
}

#[test]
fn tools_list_matches_snapshot_in_every_mode() {
    let fx = Fixture::new();
    let update = std::env::var_os("UPDATE_SNAPSHOTS").is_some();
    let mut mismatches = Vec::new();

    for mode in Mode::ALL {
        let mut server = fx.server(mode);
        let tools = rpc(&mut server, "tools/list", json!({}))["result"].clone();
        let actual = normalize(tools, &fx);
        let path = snapshot_path(mode);

        if update {
            std::fs::write(&path, &actual).unwrap();
            continue;
        }
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("missing snapshot {}", path.display()))
            .replace("\r\n", "\n");
        if expected != actual {
            mismatches.push(path.display().to_string());
        }
    }

    assert!(
        mismatches.is_empty(),
        "tools/list changed for: {mismatches:?}\n\
         If the change is intended, run \
         `UPDATE_SNAPSHOTS=1 cargo test -p kirja-mcp --test tools_list_snapshot` and review the diff."
    );
}

#[test]
fn every_tool_schema_is_a_closed_object_with_a_description() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let tools = rpc(&mut server, "tools/list", json!({}))["result"]["tools"].clone();
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(
            tool["description"].as_str().is_some_and(|d| d.len() > 20),
            "{name}: description missing or too short"
        );
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"], "object",
            "{name}: inputSchema must be an object"
        );
        if let Some(required) = schema["required"].as_array() {
            for key in required {
                let key = key.as_str().unwrap();
                assert!(
                    schema["properties"].get(key).is_some(),
                    "{name}: required '{key}' is not in properties"
                );
            }
        }
    }
}
