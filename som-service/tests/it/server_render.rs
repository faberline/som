//! Server emission from the same checked v2 bundle as the client (#161).
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use som_service::{
    Error, assemble, assemble_json, assemble_server, compile_prompt, compile_prompt_v2,
};

const PROMPT_V2: &str = include_str!("fixtures/defer-four.prompt.json");
const V1_PROMPT: &str = include_str!("../../contract/prompt.json");
const SERVER_CARGO: &str = include_str!("../../templates/server_Cargo.toml.txt");
const GOLDEN: &str = include_str!("fixtures/defer-four.server.rs");

fn value(text: &str) -> Value {
    serde_json::from_str(text).expect("independent JSON fixture")
}

fn ok<T>(result: Result<T, Error>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("unexpected error {}: {}", error.status, error.body),
    }
}

fn refused<T>(result: Result<T, Error>, status: u16, code: &str) -> Error {
    let error = match result {
        Ok(_) => panic!("expected {code}, but request was accepted"),
        Err(error) => error,
    };
    assert_eq!(error.status, status, "{}", error.body);
    assert_eq!(error.body["code"], code, "{}", error.body);
    error
}

fn pointer(error: &Error, expected: &str) {
    assert_eq!(
        error.body["diagnostics"][0]["prompt_pointer"], expected,
        "{}",
        error.body
    );
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn rehash(bundle: &mut Value) {
    let payload = json!({
        "version": bundle["version"], "assets": bundle["assets"],
        "prompt": bundle["prompt"], "dsl": bundle["dsl"],
    });
    bundle["digest"] = json!(sha(&serde_json::to_vec(&payload).unwrap()));
}

#[test]
fn server_files_for_four_operations() {
    let files = ok(assemble_server(&ok(compile_prompt_v2(&value(PROMPT_V2)))));
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(names, ["Cargo.toml", "README.md", "src/lib.rs"]);

    assert_eq!(
        files["Cargo.toml"],
        SERVER_CARGO.replace("{{PACKAGE}}", "defer_client_server")
    );

    let lib = &files["src/lib.rs"];
    assert!(!lib.contains("{{"), "placeholder left in src/lib.rs");

    // The golden has three parts, split by a `//---` line: trait methods,
    // routes and handlers. Each must appear in src/lib.rs, in that order.
    let parts: Vec<&str> = GOLDEN.split("\n//---\n").collect();
    assert_eq!(parts.len(), 3, "golden must have three parts");
    let mut at = 0;
    for part in parts {
        let part = part.trim_end();
        let found = lib[at..]
            .find(part)
            .unwrap_or_else(|| panic!("golden part missing or out of order:\n{part}"));
        at += found + part.len();
    }
}

#[test]
fn server_refuses_a_v1_bundle() {
    let v1 = ok(compile_prompt(&value(V1_PROMPT)));
    pointer(
        &refused(assemble_server(&v1), 400, "INVALID_BUNDLE"),
        "/bundle/prompt/version",
    );
}

#[test]
fn server_checks_the_bundle_like_the_client() {
    let bundle = ok(compile_prompt_v2(&value(PROMPT_V2)));

    let mut changed = bundle.clone();
    changed["dsl"]["operations"][0]["method"] = json!("DELETE");
    rehash(&mut changed);
    pointer(
        &refused(assemble_server(&changed), 400, "INVALID_BUNDLE"),
        "/bundle/dsl",
    );

    let mut zeroed = bundle.clone();
    zeroed["digest"] = json!("0".repeat(64));
    pointer(
        &refused(assemble_server(&zeroed), 400, "INVALID_BUNDLE"),
        "/bundle/digest",
    );

    let mut reassets = bundle.clone();
    reassets["assets"]["sha256"] = json!("0".repeat(64));
    refused(assemble_server(&reassets), 400, "ASSET_HASH_MISMATCH");
}

#[test]
fn assemble_json_emit() {
    let bundle = ok(compile_prompt_v2(&value(PROMPT_V2)));

    let plain = ok(assemble_json(&json!({"bundle": bundle}).to_string()));
    let client = ok(assemble_json(
        &json!({"bundle": bundle, "emit": "client"}).to_string(),
    ));
    assert_eq!(client, plain);

    let server = ok(assemble_json(
        &json!({"bundle": bundle, "emit": "server"}).to_string(),
    ));
    let names: Vec<&str> = server["files"]
        .as_object()
        .expect("files object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(names, ["Cargo.toml", "README.md", "src/lib.rs"]);

    let web = refused(
        assemble_json(&json!({"bundle": bundle, "emit": "web"}).to_string()),
        400,
        "INVALID_SCHEMA",
    );
    pointer(&web, "/emit");

    refused(
        assemble_json(&json!({"bundle": bundle, "other": 1}).to_string()),
        400,
        "INVALID_SCHEMA",
    );
}

#[test]
fn server_keeps_aliases_and_argument_names() {
    let mut prompt = value(PROMPT_V2);
    prompt["operations"] = json!([{
        "alias": "drop_task", "name": "task_cancel",
        "inputs": [
            {"name": "body", "type": "string", "parameter": "queue"},
            {"name": "status", "type": "string", "parameter": "task_id"}
        ]
    }]);
    let files = ok(assemble_server(&ok(compile_prompt_v2(&prompt))));
    let lib = &files["src/lib.rs"];
    assert!(lib.contains("fn drop_task("), "{lib}");
    assert!(lib.contains("body: String,"), "{lib}");
    assert!(lib.contains("status: String,"), "{lib}");
    assert!(lib.contains("handle_drop_task::<H>"), "{lib}");
    assert!(lib.contains("let (body, status) = __path;"), "{lib}");
}

#[test]
fn core_pins_match_manifest() {
    const MANIFEST: &str = include_str!("../../Cargo.toml");
    for line in [
        "openapi-codegen = { git = \"https://github.com/faberline/core\", tag = \"v0.6.6\" }",
        "server-lifecycle = { git = \"https://github.com/faberline/core\", tag = \"v0.6.6\" }",
        "service-http = { git = \"https://github.com/faberline/core\", tag = \"v0.6.6\" }",
    ] {
        assert!(MANIFEST.contains(line), "missing `{line}` in Cargo.toml");
    }
    assert!(
        SERVER_CARGO.contains("tag = \"v0.6.6\" }"),
        "{SERVER_CARGO}"
    );
}

#[test]
fn no_core_pin_is_left_at_v0_5_2() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.5.2")),
                "{name} still pins core v0.5.2: `{line}`"
            );
        }
    }
    assert!(
        include_str!("../../templates/resource/Cargo.lock.txt")
            .contains("faberline/core?tag=v0.6.6#"),
        "resource lock does not pin core v0.6.6"
    );
}

#[test]
fn no_core_pin_is_left_at_v0_6_1() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.6.1")),
                "{name} still pins core v0.6.1: `{line}`"
            );
        }
    }
}

#[test]
fn no_core_pin_is_left_at_v0_6_2() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.6.2")),
                "{name} still pins core v0.6.2: `{line}`"
            );
        }
    }
}

#[test]
fn no_core_pin_is_left_at_v0_6_3() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.6.3")),
                "{name} still pins core v0.6.3: `{line}`"
            );
        }
    }
}

#[test]
fn no_core_pin_is_left_at_v0_6_4() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.6.4")),
                "{name} still pins core v0.6.4: `{line}`"
            );
        }
    }
}

#[test]
fn no_core_pin_is_left_at_v0_6_5() {
    const TEXTS: [(&str, &str); 6] = [
        ("Cargo.toml", include_str!("../../Cargo.toml")),
        (
            "reference/order/Cargo.toml",
            include_str!("../../reference/order/Cargo.toml"),
        ),
        (
            "templates/server_Cargo.toml.txt",
            include_str!("../../templates/server_Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.toml.txt",
            include_str!("../../templates/resource/Cargo.toml.txt"),
        ),
        (
            "templates/resource/Cargo.lock.txt",
            include_str!("../../templates/resource/Cargo.lock.txt"),
        ),
        ("Cargo.lock", include_str!("../../Cargo.lock")),
    ];
    for (name, text) in TEXTS {
        for line in text.lines() {
            assert!(
                !(line.contains("faberline/core") && line.contains("v0.6.5")),
                "{name} still pins core v0.6.5: `{line}`"
            );
        }
    }
}

#[test]
fn server_uses_core_error_envelope() {
    assert!(SERVER_CARGO.contains(
        "service-http = { git = \"https://github.com/faberline/core\", tag = \"v0.6.6\" }"
    ));
    let files = ok(assemble_server(&ok(compile_prompt_v2(&value(PROMPT_V2)))));
    let lib = &files["src/lib.rs"];
    assert!(
        lib.contains("pub use service_http::ErrorEnvelope;"),
        "{lib}"
    );
    assert!(!lib.contains("pub struct ErrorEnvelope"), "{lib}");
    assert!(!lib.contains("{{"), "placeholder left in src/lib.rs");
}

const PROMPT_V7: &str = include_str!("fixtures/defer-seven.prompt.json");
const GOLDEN_V7: &str = include_str!("fixtures/defer-seven.server.rs");

#[test]
fn seven_operations_render_client_and_server() {
    let bundle = ok(compile_prompt_v2(&value(PROMPT_V7)));

    let client = ok(assemble(&bundle));
    let client_lib = &client["src/client.rs"];
    for name in [
        "task_status",
        "task_create",
        "queue_put",
        "task_cancel",
        "queue_list",
        "queue_get",
        "task_list",
    ] {
        assert!(
            client_lib.contains(&format!("pub fn {name}(")),
            "missing client method {name}"
        );
    }
    let manifest: Value = serde_json::from_str(&client[".openapi-codegen.json"]).unwrap();
    assert_eq!(
        manifest["operations"],
        json!([
            "task_status",
            "task_create",
            "queue_put",
            "task_cancel",
            "queue_list",
            "queue_get",
            "task_list"
        ])
    );

    let files = ok(assemble_server(&bundle));
    let lib = &files["src/lib.rs"];
    assert!(!lib.contains("{{"), "placeholder left in src/lib.rs");
    assert_eq!(lib.matches(".route(").count(), 7, "{lib}");

    let parts: Vec<&str> = GOLDEN_V7.split("\n//---\n").collect();
    assert_eq!(parts.len(), 3, "golden must have three parts");
    let mut at = 0;
    for part in parts {
        let part = part.trim_end();
        let found = lib[at..]
            .find(part)
            .unwrap_or_else(|| panic!("golden part missing or out of order:\n{part}"));
        at += found + part.len();
    }
}

#[test]
fn client_v2_manifest_lists_tokio() {
    const CLIENT_MANIFEST: &str = include_str!("../../templates/client_v2_Cargo.toml.txt");
    const CLIENT_LOCK: &str = include_str!("../../templates/client_v2_Cargo.lock.txt");
    let tokio_line = CLIENT_MANIFEST
        .lines()
        .find(|line| line.starts_with("tokio = "))
        .unwrap_or_else(|| panic!("no tokio line in client manifest:\n{CLIENT_MANIFEST}"));
    assert!(tokio_line.contains("\"rt\""), "{tokio_line}");
    assert!(tokio_line.contains("\"time\""), "{tokio_line}");

    let root = CLIENT_LOCK
        .split("\n[[package]]\n")
        .find(|block| block.contains("name = \"{{PACKAGE}}\""))
        .unwrap_or_else(|| panic!("no root package block in client lock"));
    assert!(root.lines().any(|line| line == " \"tokio\","), "{root}");
}
