use std::sync::Arc;
use std::time::Duration;

use cdr_mcp_server::broker::{BridgeBroker, BridgeIdentity, ProjectRegistration};
use cdr_mcp_server::mcp_http::mcp_router;
use cdr_mcp_server::oauth::{OAuthProvider, OAuthProviderConfig};
use cdr_mcp_server::oauth_store::{OAuthStore, OAuthStoreLimits, OAuthTokenRecord};
use cdr_mcp_server::tool_dispatcher::{BrokerToolDispatcher, PRODUCTION_CONNECTOR_RESOURCE};
use cdr_remote_protocol::message::{BridgeResult, GatewayCommand};
use chrono::{TimeDelta, Utc};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const TOKEN_A: &str = "generic-token-a";
const TOKEN_A_REFRESHED: &str = "generic-token-a-refreshed-2";
const TOKEN_B: &str = "generic-token-b";
const TOKEN_READ_ONLY: &str = "generic-token-read-only";
const TOKEN_OBSERVE: &str = "generic-token-observe";
const TOKEN_OBSERVE_REFRESHED: &str = "generic-token-observe-refreshed";
const DEVICE_A: &str = "windows-a";
const DEVICE_B: &str = "windows-b";
const PROJECT_SCOPE: &str = "project-scope-1234";
const PROJECT_NAME: &str = "Sample";
const PROJECT_THREAD: &str = "thread-a";
const PROJECT_BINDING: &str = "binding-12345678";
const PROJECT_RESOURCE: &str = "https://simdorei.duckdns.org/mcp";
const PUBLIC_BASE_URL: &str = "https://simdorei.duckdns.org";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

struct FakeBridge {
    identity: BridgeIdentity,
    disconnected: CancellationToken,
    responder: JoinHandle<()>,
}

impl FakeBridge {
    fn identity(&self) -> &BridgeIdentity {
        &self.identity
    }
}

impl Drop for FakeBridge {
    fn drop(&mut self) {
        self.responder.abort();
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    broker: BridgeBroker,
    shutdown: CancellationToken,
    client: reqwest::Client,
    base: String,
}

impl Fixture {
    async fn call(&self, token: &str, id: u64, name: &str, arguments: Value) -> Value {
        self.post(
            token,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }),
        )
        .await
    }

    async fn post(&self, token: &str, body: Value) -> Value {
        let response = self
            .client
            .post(format!("{}/mcp", self.base))
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .expect("send MCP request");
        let status = response.status();
        response
            .json()
            .await
            .unwrap_or_else(|error| panic!("decode MCP response {status}: {error}"))
    }

    async fn call_structured(&self, token: &str, id: u64, name: &str, arguments: Value) -> Value {
        let response = self.call(token, id, name, arguments).await;
        structured(&response)
    }

    async fn select(&self, token: &str, id: u64, device: &str) -> String {
        let value = self
            .call_structured(
                token,
                id,
                "select_device",
                json!({
                    "device_id": device,
                    "working_directory": "/tmp",
                    "connector_resource": PRODUCTION_CONNECTOR_RESOURCE
                }),
            )
            .await;
        selection_id(&value)
    }
}

async fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("temporary project");
    let broker = BridgeBroker::new(Duration::from_secs(5));
    let shutdown = CancellationToken::new();
    let oauth = seeded_oauth(temp.path());
    let dispatcher = Arc::new(BrokerToolDispatcher::new(
        broker.clone(),
        PRODUCTION_CONNECTOR_RESOURCE.to_owned(),
    ));
    let app = mcp_router(&oauth, dispatcher, shutdown.clone()).expect("build MCP router");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind generic gateway");
    let address = listener.local_addr().expect("generic gateway address");
    let server_stop = shutdown.clone();
    tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(server_stop.cancelled_owned())
            .await
            .expect("serve generic gateway");
    });
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("generic HTTP client");
    Fixture {
        _temp: temp,
        broker,
        shutdown,
        client,
        base: format!("http://{address}"),
    }
}

fn seeded_oauth(path: &std::path::Path) -> OAuthProvider {
    let store = Arc::new(
        OAuthStore::open(&path.join("oauth.sqlite3"), OAuthStoreLimits::default())
            .expect("open OAuth store"),
    );
    store
        .save_token_pair(
            &token(
                TOKEN_A,
                Some(PRODUCTION_CONNECTOR_RESOURCE),
                &["files:read", "files:write"],
            ),
            &token(
                "generic-token-a-refreshed",
                None,
                &["files:read", "files:write"],
            ),
            "generic-family-a",
        )
        .expect("seed token-a pair");
    store
        .save_token_pair(
            &token(
                TOKEN_A_REFRESHED,
                Some(PRODUCTION_CONNECTOR_RESOURCE),
                &["files:read", "files:write"],
            ),
            &token(
                "generic-token-a-refreshed-2-refreshed",
                None,
                &["files:read", "files:write"],
            ),
            "generic-family-a-refreshed",
        )
        .expect("seed token-a-refreshed pair");
    store
        .save_token_pair(
            &token(
                TOKEN_B,
                Some(PRODUCTION_CONNECTOR_RESOURCE),
                &["files:read", "files:write"],
            ),
            &token(
                "generic-token-b-refreshed",
                None,
                &["files:read", "files:write"],
            ),
            "generic-family-b",
        )
        .expect("seed token-b pair");
    store
        .save_token_pair(
            &token(
                TOKEN_READ_ONLY,
                Some(PRODUCTION_CONNECTOR_RESOURCE),
                &["files:read"],
            ),
            &token("generic-token-read-only-refreshed", None, &["files:read"]),
            "generic-family-read-only",
        )
        .expect("seed read-only pair");
    store
        .save_token_pair(
            &token(
                TOKEN_OBSERVE,
                Some(PRODUCTION_CONNECTOR_RESOURCE),
                &["files:read", "computer:observe"],
            ),
            &token(
                TOKEN_OBSERVE_REFRESHED,
                None,
                &["files:read", "computer:observe"],
            ),
            "generic-family-observe",
        )
        .expect("seed observe pair");
    OAuthProvider::new(
        store,
        OAuthProviderConfig {
            public_base_url: PUBLIC_BASE_URL.parse().expect("public URL"),
            owner_token: "owner-secret-12345678901234567890".to_owned(),
            ..OAuthProviderConfig::default()
        },
    )
    .expect("create OAuth provider")
}

fn token(value: &str, resource: Option<&str>, scopes: &[&str]) -> OAuthTokenRecord {
    OAuthTokenRecord {
        token: value.to_owned(),
        client_id: if value.starts_with(TOKEN_B) {
            "client-b".to_owned()
        } else {
            "client-a".to_owned()
        },
        scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        expires_at: Some(4_000_000_000),
        resource: resource.map(str::to_owned),
        subject: Some("owner".to_owned()),
    }
}

async fn attach_device(broker: &BridgeBroker, device: &str) -> FakeBridge {
    let mut attachment = broker.attach(device).await;
    let identity = attachment.identity().clone();
    if device == DEVICE_A {
        broker
            .upsert(
                &identity,
                ProjectRegistration {
                    project_scope: PROJECT_SCOPE.to_owned(),
                    binding_id: PROJECT_BINDING.to_owned(),
                    thread_id: PROJECT_THREAD.to_owned(),
                    project_name: PROJECT_NAME.to_owned(),
                    expires_at: Utc::now() + TimeDelta::minutes(5),
                },
            )
            .await
            .expect("register project");
    }
    let disconnected = attachment.disconnected.clone();
    let responder_broker = broker.clone();
    let responder_identity = identity.clone();
    let responder = tokio::spawn(async move {
        while let Some(command) = attachment.commands.recv().await {
            let result = match command {
                GatewayCommand::DeviceSession { request_id, .. }
                | GatewayCommand::ProjectSession { request_id, .. } => {
                    BridgeResult::ProjectSessionResult { request_id }
                }
                GatewayCommand::ProjectInfo {
                    request_id,
                    thread_id,
                    ..
                } => BridgeResult::ProjectInfoResult {
                    request_id,
                    output: cdr_remote_protocol::message::ProjectInfoOutput {
                        root: "/tmp".into(),
                        thread_id,
                    },
                },
                GatewayCommand::ProjectOperation {
                    request_id,
                    operation,
                    ..
                } => bridge_operation_result(request_id, operation),
                other => panic!("unexpected bridge command: {other:?}"),
            };
            responder_broker.complete(&responder_identity, result).await;
        }
    });
    FakeBridge {
        identity,
        disconnected,
        responder,
    }
}

fn structured(response: &Value) -> Value {
    let value = response
        .pointer("/result/structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("missing structuredContent: {response}"));
    assert!(
        response["result"]["isError"].as_bool() != Some(true),
        "unexpected tool error: {response}"
    );
    value
}

fn selection_id(value: &Value) -> String {
    let selection = value["selection_id"].as_str().expect("selection_id");
    assert_eq!(selection.len(), 32, "selection_id must be 32 characters");
    assert!(
        selection
            .chars()
            .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character)),
        "selection_id must be lowercase hex"
    );
    selection.to_owned()
}

fn has_input_schema(tool: &Value) -> bool {
    tool["inputSchema"]
        .as_object()
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .is_some_and(|properties| properties.contains_key("selection_id"))
}

fn has_output_schema(tool: &Value) -> bool {
    tool["outputSchema"]
        .as_object()
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .is_some_and(|properties| properties.contains_key("selection_id"))
}

fn selection_tool_names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter(|tool| has_input_schema(tool))
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect()
}

fn output_tool_names(tools: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = tools
        .iter()
        .filter(|tool| has_output_schema(tool))
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect();
    names.sort();
    names
}

fn metadata_case(value: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "device_info",
            "arguments": {},
            "_meta": {"openai/session": value}
        }
    })
}

#[tokio::test]
async fn discovery_lists_devices_and_capability_inventory_without_metadata() {
    let fixture = fixture().await;
    let listed = fixture
        .post(
            TOKEN_A,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
        )
        .await;
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 51);
    assert_eq!(selection_tool_names(tools).len(), 49);
    assert_eq!(
        output_tool_names(tools),
        [
            "device_info",
            "select_device",
            "select_project",
            "set_working_directory"
        ]
    );
    assert_eq!(
        output_tool_names(tools),
        [
            "device_info",
            "select_device",
            "select_project",
            "set_working_directory"
        ]
    );

    let devices = fixture
        .call_structured(TOKEN_A, 2, "list_devices", json!({}))
        .await;
    assert!(devices["devices"].is_array());
    let inventory = fixture
        .call_structured(TOKEN_A, 3, "capability_inventory", json!({}))
        .await;
    assert!(!inventory.as_object().expect("inventory object").is_empty());

    let list_devices = tools
        .iter()
        .find(|tool| tool["name"].as_str() == Some("list_devices"))
        .expect("list_devices tool");
    assert!(!has_input_schema(list_devices));
    let capability_inventory = tools
        .iter()
        .find(|tool| tool["name"].as_str() == Some("capability_inventory"))
        .expect("capability_inventory tool");
    assert!(!has_input_schema(capability_inventory));

    fixture.shutdown.cancel();
}

#[tokio::test]
async fn missing_and_invalid_tokens_are_unauthorized() {
    let fixture = fixture().await;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    for token in ["", "not-a-seeded-token"] {
        let response = fixture
            .client
            .post(format!("{}/mcp", fixture.base))
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .expect("send unauthorized request");
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert!(response.headers().contains_key("www-authenticate"));
    }
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn selector_mints_handle_and_device_info_reuses_it() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selection = fixture.select(TOKEN_A, 2, DEVICE_A).await;
    let info = fixture
        .call_structured(
            TOKEN_A,
            3,
            "device_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert_eq!(info["device_id"], DEVICE_A);
    assert_eq!(info["selection_id"], selection);

    let directory = fixture
        .call_structured(
            TOKEN_A,
            4,
            "set_working_directory",
            json!({"working_directory": "/tmp/selected", "selection_id": selection}),
        )
        .await;
    assert_eq!(directory["selection_id"], selection);

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn refreshed_token_preserves_selection_and_other_client_cannot_use_it() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selection = fixture.select(TOKEN_A, 2, DEVICE_A).await;
    let refreshed = fixture
        .call_structured(
            TOKEN_A_REFRESHED,
            3,
            "device_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert_eq!(refreshed["device_id"], DEVICE_A);
    assert_eq!(refreshed["selection_id"], selection);

    let other = fixture
        .call(
            TOKEN_B,
            4,
            "device_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert!(other["result"]["isError"].as_bool().unwrap_or(false));
    let original = fixture
        .call_structured(
            TOKEN_A,
            5,
            "device_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert_eq!(original["selection_id"], selection);

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn two_pc_selections_remain_independent_and_reselecting_retires_prior_handle() {
    let fixture = fixture().await;
    let attachment_a = attach_device(&fixture.broker, DEVICE_A).await;
    let attachment_b = attach_device(&fixture.broker, DEVICE_B).await;
    let (selection_a, selection_b) = tokio::join!(
        fixture.select(TOKEN_A, 2, DEVICE_A),
        fixture.select(TOKEN_B, 3, DEVICE_B)
    );
    assert_ne!(selection_a, selection_b);

    let info_a = fixture
        .call_structured(
            TOKEN_A,
            4,
            "device_info",
            json!({"selection_id": selection_a}),
        )
        .await;
    assert_eq!(info_a["device_id"], DEVICE_A);
    let info_b = fixture
        .call_structured(
            TOKEN_B,
            5,
            "device_info",
            json!({"selection_id": selection_b}),
        )
        .await;
    assert_eq!(info_b["device_id"], DEVICE_B);

    let replacement = fixture.select(TOKEN_A, 6, DEVICE_A).await;
    assert_ne!(replacement, selection_a);
    let retired = fixture
        .call(
            TOKEN_A,
            7,
            "device_info",
            json!({"selection_id": selection_a}),
        )
        .await;
    assert!(retired["result"]["isError"].as_bool().unwrap_or(false));
    let still_b = fixture
        .call_structured(
            TOKEN_B,
            8,
            "device_info",
            json!({"selection_id": selection_b}),
        )
        .await;
    assert_eq!(still_b["device_id"], DEVICE_B);

    attachment_a.disconnected.cancel();
    attachment_b.disconnected.cancel();
    fixture.broker.detach(attachment_a.identity()).await;
    fixture.broker.detach(attachment_b.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn bridge_detach_and_reconnect_do_not_reuse_old_device_handle() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selection = fixture.select(TOKEN_A, 2, DEVICE_A).await;
    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    let _replacement = attach_device(&fixture.broker, DEVICE_A).await;
    let stale = fixture
        .call(
            TOKEN_A,
            3,
            "device_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert!(stale["result"]["isError"].as_bool().unwrap_or(false));
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn select_project_returns_generic_handle_and_project_info_reuses_it() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selected = fixture
        .call_structured(
            TOKEN_A,
            2,
            "select_project",
            json!({
                "project_scope": PROJECT_SCOPE,
                "connector_resource": PROJECT_RESOURCE
            }),
        )
        .await;
    let selection = selection_id(&selected);
    let info = fixture
        .call_structured(
            TOKEN_A,
            3,
            "project_info",
            json!({"selection_id": selection}),
        )
        .await;
    assert_eq!(info["root"], "/tmp");
    assert_eq!(info["thread_id"], PROJECT_THREAD);
    assert!(info.get("selection_id").is_none());

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn stateful_handles_reject_missing_invalid_and_mixed_metadata() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selection = fixture.select(TOKEN_A, 2, DEVICE_A).await;

    let missing = fixture.call(TOKEN_A, 3, "device_info", json!({})).await;
    assert!(missing["result"]["isError"].as_bool().unwrap_or(false));

    let invalid = fixture
        .call(
            TOKEN_A,
            4,
            "device_info",
            json!({"selection_id": "not-a-valid-selection"}),
        )
        .await;
    assert!(invalid["result"]["isError"].as_bool().unwrap_or(false));

    let uppercase = fixture
        .call(
            TOKEN_A,
            5,
            "device_info",
            json!({"selection_id": "A".repeat(32)}),
        )
        .await;
    assert!(uppercase["result"]["isError"].as_bool().unwrap_or(false));

    let mixed = fixture
        .post(
            TOKEN_A,
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "device_info",
                    "arguments": {"selection_id": selection},
                    "_meta": {"openai/session": "generic-session"}
                }
            }),
        )
        .await;
    assert!(mixed["result"]["isError"].as_bool().unwrap_or(false));

    let fresh = fixture
        .call_structured(
            TOKEN_A,
            7,
            "select_device",
            json!({
                "device_id": DEVICE_A,
                "working_directory": "/tmp",
                "connector_resource": PRODUCTION_CONNECTOR_RESOURCE,
                "selection_id": Value::Null
            }),
        )
        .await;
    assert_eq!(fresh["device_id"], DEVICE_A);
    let fresh_selection = selection_id(&fresh);
    assert_ne!(fresh_selection, selection);

    for value in [Value::Null, json!(7), json!("")] {
        let malformed = fixture.post(TOKEN_A, metadata_case(&value)).await;
        assert!(
            malformed["result"]["isError"].as_bool().unwrap_or(false),
            "malformed metadata should fail: {malformed}"
        );
        assert!(
            malformed["result"].to_string().contains("openai/session"),
            "malformed metadata should name openai/session: {malformed}"
        );
    }

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn legacy_openai_session_selection_still_works_without_selection_id() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selected = fixture
        .post(
            TOKEN_A,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "select_device",
                    "arguments": {
                        "device_id": DEVICE_A,
                        "working_directory": "/tmp",
                        "connector_resource": PRODUCTION_CONNECTOR_RESOURCE
                    },
                    "_meta": {"openai/session": "legacy-session"}
                }
            }),
        )
        .await;
    let value = structured(&selected);
    assert_eq!(value["device_id"], DEVICE_A);
    assert!(value.get("selection_id").is_none());

    let info = fixture
        .post(
            TOKEN_A,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "device_info",
                    "arguments": {},
                    "_meta": {"openai/session": "legacy-session"}
                }
            }),
        )
        .await;
    let value = structured(&info);
    assert_eq!(value["device_id"], DEVICE_A);
    assert!(value.get("selection_id").is_none());

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn read_only_token_cannot_write_project_file_even_with_handle() {
    let fixture = fixture().await;
    let attachment = attach_device(&fixture.broker, DEVICE_A).await;
    let selection = fixture.select(TOKEN_READ_ONLY, 2, DEVICE_A).await;
    let write = fixture
        .call(
            TOKEN_READ_ONLY,
            3,
            "write_project_file",
            json!({
                "path": "blocked.txt",
                "content": "blocked",
                "selection_id": selection
            }),
        )
        .await;
    assert!(write["result"]["isError"].as_bool().unwrap_or(false));
    assert!(
        write["result"]["content"]
            .as_array()
            .is_some_and(|content| !content.is_empty())
    );

    attachment.disconnected.cancel();
    fixture.broker.detach(attachment.identity()).await;
    fixture.shutdown.cancel();
}

fn bridge_operation_result(
    request_id: String,
    operation: cdr_remote_protocol::ProjectOperation,
) -> BridgeResult {
    use cdr_remote_protocol::output::{
        ComputerOutput, ComputerScreenshotMediaType, ComputerWindowEntry, CoreOutput, ImageEntry,
    };
    use cdr_remote_protocol::request::{ComputerRequest, TerminalRequest};
    match operation {
        cdr_remote_protocol::ProjectOperation::Computer(ComputerRequest::ComputerScreenshot {
            window_id,
        }) => BridgeResult::ProjectOperationResult {
            request_id,
            output: cdr_remote_protocol::ProjectOperationOutput::Computer(
                ComputerOutput::ComputerScreenshot {
                    observation_id: "obs-fixture-1".into(),
                    window: ComputerWindowEntry {
                        window_id,
                        title: "Fixture".into(),
                        process_name: "fixture".into(),
                        left: 0,
                        top: 0,
                        width: 1,
                        height: 1,
                        active: true,
                    },
                    media_type: ComputerScreenshotMediaType::Png,
                    data_base64: tiny_png_base64(),
                },
            ),
        },
        cdr_remote_protocol::ProjectOperation::Core(
            cdr_remote_protocol::request::CoreRequest::RetrieveImage { path },
        ) => BridgeResult::ProjectOperationResult {
            request_id,
            output: cdr_remote_protocol::ProjectOperationOutput::Core(CoreOutput::ImageRetrieve {
                image: ImageEntry {
                    path,
                    media_type: "image/png".into(),
                    size_bytes: 0,
                },
                data_base64: tiny_png_base64(),
            }),
        },
        cdr_remote_protocol::ProjectOperation::Terminal(TerminalRequest::TerminalExec {
            environment,
            ..
        }) => BridgeResult::OperationError {
            request_id,
            error_code: "fixture".into(),
            message: format!(
                "fixture-env:{}",
                serde_json::to_string(&environment).unwrap()
            ),
        },
        other => panic!("unexpected operation: {other:?}"),
    }
}

fn tiny_png_base64() -> String {
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==".to_owned()
}

#[tokio::test]
async fn screenshot_returns_guidance_image_and_metadata() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let selection_id = fixture.select(TOKEN_OBSERVE, 1, DEVICE_A).await;
    let response = fixture
        .call(
            TOKEN_OBSERVE,
            2,
            "screenshot_computer_window",
            json!({"window_id": 1, "selection_id": selection_id}),
        )
        .await;
    assert!(!response["result"]["isError"].as_bool().unwrap_or(true));
    let content = response["result"]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(content.len(), 2);
    assert_eq!(
        content[0]["text"].as_str().expect("guidance text"),
        "Use observation_id from structuredContent for exactly one input action within 30 seconds."
    );
    assert_eq!(content[1]["type"].as_str().expect("image type"), "image");
    assert_eq!(
        content[1]["data"].as_str().expect("image data"),
        tiny_png_base64()
    );
    assert_eq!(
        content[1]["mimeType"].as_str().expect("image mime"),
        "image/png"
    );
    let metadata = response["result"]["structuredContent"]
        .as_object()
        .expect("structuredContent object");
    assert_eq!(
        metadata["kind"].as_str().expect("kind"),
        "computer_screenshot"
    );
    assert_eq!(
        metadata["observation_id"].as_str().expect("observation_id"),
        "obs-fixture-1"
    );
    assert_eq!(
        metadata["window"]["window_id"].as_u64().expect("window_id"),
        1
    );
    assert_eq!(
        metadata["media_type"].as_str().expect("media_type"),
        "image/png"
    );
    assert!(metadata.get("data_base64").is_none());
    assert!(metadata.get("selection_id").is_none());
    drop(bridge);
}

#[tokio::test]
async fn screenshot_legacy_session_returns_guidance_image_and_metadata() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let select = fixture
        .post(
            TOKEN_OBSERVE,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "select_device",
                    "arguments": {"device_id": DEVICE_A, "working_directory": "/tmp", "connector_resource": PRODUCTION_CONNECTOR_RESOURCE},
                    "_meta": {"openai/session": "legacy-session-1"}
                }
            }),
        )
        .await;
    assert!(!select["result"]["isError"].as_bool().unwrap_or(true));
    assert_eq!(select["result"]["structuredContent"]["device_id"], DEVICE_A);
    let response = fixture
        .post(
            TOKEN_OBSERVE,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "screenshot_computer_window",
                    "arguments": {"window_id": 1},
                    "_meta": {"openai/session": "legacy-session-1"}
                }
            }),
        )
        .await;
    assert!(!response["result"]["isError"].as_bool().unwrap_or(true));
    let content = response["result"]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(content.len(), 2);
    assert_eq!(
        content[0]["text"].as_str().expect("guidance text"),
        "Use observation_id from structuredContent for exactly one input action within 30 seconds."
    );
    assert_eq!(content[1]["type"].as_str().expect("image type"), "image");
    assert_eq!(
        content[1]["data"].as_str().expect("image data"),
        tiny_png_base64()
    );
    assert_eq!(
        content[1]["mimeType"].as_str().expect("image mime"),
        "image/png"
    );
    let metadata = response["result"]["structuredContent"]
        .as_object()
        .expect("structuredContent object");
    assert_eq!(
        metadata["kind"].as_str().expect("kind"),
        "computer_screenshot"
    );
    assert_eq!(
        metadata["observation_id"].as_str().expect("observation_id"),
        "obs-fixture-1"
    );
    assert_eq!(
        metadata["window"]["window_id"].as_u64().expect("window_id"),
        1
    );
    assert_eq!(
        metadata["media_type"].as_str().expect("media_type"),
        "image/png"
    );
    assert!(metadata.get("data_base64").is_none());
    assert!(metadata.get("selection_id").is_none());
    drop(bridge);
}

#[tokio::test]
async fn retrieve_image_remains_native_image_only() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let selection_id = fixture.select(TOKEN_OBSERVE, 1, DEVICE_A).await;
    let response = fixture
        .call(
            TOKEN_OBSERVE,
            2,
            "retrieve_image",
            json!({"path": "fixture.png", "selection_id": selection_id}),
        )
        .await;
    assert!(!response["result"]["isError"].as_bool().unwrap_or(true));
    let content = response["result"]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str().expect("image type"), "image");
    assert_eq!(
        content[0]["data"].as_str().expect("image data"),
        tiny_png_base64()
    );
    assert_eq!(
        content[0]["mimeType"].as_str().expect("image mime"),
        "image/png"
    );
    assert!(response["result"].get("structuredContent").is_none());
    drop(bridge);
}

#[tokio::test]
async fn screenshot_requires_computer_observe_scope() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let selection_id = fixture.select(TOKEN_READ_ONLY, 1, DEVICE_A).await;
    let response = fixture
        .call(
            TOKEN_READ_ONLY,
            2,
            "screenshot_computer_window",
            json!({"window_id": 1, "selection_id": selection_id}),
        )
        .await;
    assert!(response["result"]["isError"].as_bool().unwrap_or(false));
    let content = response["result"]["content"]
        .as_array()
        .expect("content array");
    assert!(
        content[0]["text"]
            .as_str()
            .expect("error text")
            .contains("computer:observe")
    );
    drop(bridge);
}

#[tokio::test]
async fn terminal_exec_environment_omitted_null_and_nonempty_reach_broker() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let selection_id = fixture.select(TOKEN_A, 10, DEVICE_A).await;
    for (id, mut arguments) in [
        (1u64, json!({"command": "echo fixture"})),
        (2, json!({"command": "echo fixture", "environment": null})),
        (
            3,
            json!({"command": "echo fixture", "environment": {"KEY": "VALUE"}}),
        ),
    ] {
        arguments["selection_id"] = json!(selection_id);
        let response = fixture.call(TOKEN_A, id, "terminal_exec", arguments).await;
        assert!(response["result"]["isError"].as_bool().unwrap_or(false));
        let content = response["result"]["content"]
            .as_array()
            .expect("content array");
        let text = content[0]["text"].as_str().expect("error text");
        let payload = text
            .strip_prefix("local bridge operation failed: fixture-env:")
            .expect("bridge fixture marker");
        let observed: serde_json::Value = serde_json::from_str(payload)
            .unwrap_or_else(|error| panic!("parse observed env: {error}"));
        match id {
            1 | 2 => assert_eq!(observed, json!({})),
            _ => assert_eq!(observed, json!({"KEY": "VALUE"})),
        }
    }
    fixture.shutdown.cancel();
    drop(bridge);
}
fn pin_call(
    _token: &str,
    id: u64,
    name: &str,
    arguments: Value,
    selection_id: Option<&str>,
    session: Option<&str>,
) -> Value {
    let mut params = json!({"name": name});
    params["arguments"] = arguments;
    if let Some(sid) = selection_id {
        params["arguments"]["selection_id"] = json!(sid);
    }
    if let Some(s) = session {
        params["_meta"] = json!({"openai/session": s});
    }
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})
}

#[tokio::test]
async fn project_pin_generic_mode() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let identity = bridge.identity().clone();
    fixture
        .broker
        .upsert(
            &identity,
            ProjectRegistration {
                project_scope: "project-scope-second".into(),
                binding_id: "binding-second".into(),
                thread_id: "thread-second".into(),
                project_name: "Second".into(),
                expires_at: Utc::now() + TimeDelta::minutes(5),
            },
        )
        .await
        .expect("register second project");
    let args = json!({"connector_resource": PROJECT_RESOURCE, "project_scope": PROJECT_SCOPE});
    let resp = fixture
        .call(TOKEN_A, 1, "select_project", args.clone())
        .await;
    assert_eq!(resp["result"]["isError"].as_bool(), Some(false));
    let handle = selection_id(&structured(&resp));
    let args2 = json!({"connector_resource": PROJECT_RESOURCE, "project_scope": "project-scope-second", "selection_id": handle});
    let resp2 = fixture.call(TOKEN_A, 2, "select_project", args2).await;
    assert_eq!(resp2["result"]["isError"].as_bool(), Some(true));
    let msg = resp2["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(msg.contains("different project thread"), "got: {msg}");
    let info = fixture
        .call_structured(TOKEN_A, 3, "project_info", json!({"selection_id": handle}))
        .await;
    assert_eq!(info["thread_id"], PROJECT_THREAD);
    let resp4 = fixture.call(TOKEN_A, 4, "select_project", json!({"connector_resource": PROJECT_RESOURCE, "project_scope": "project-scope-second"})).await;
    assert_eq!(resp4["result"]["isError"].as_bool(), Some(false));
    let s4 = structured(&resp4);
    assert_eq!(s4["thread_id"], "thread-second");
    drop(bridge);
    fixture.shutdown.cancel();
}

#[tokio::test]
async fn project_pin_legacy_mode() {
    let fixture = fixture().await;
    let bridge = attach_device(&fixture.broker, DEVICE_A).await;
    let identity = bridge.identity().clone();
    fixture
        .broker
        .upsert(
            &identity,
            ProjectRegistration {
                project_scope: "project-scope-second".into(),
                binding_id: "binding-second".into(),
                thread_id: "thread-second".into(),
                project_name: "Second".into(),
                expires_at: Utc::now() + TimeDelta::minutes(5),
            },
        )
        .await
        .expect("register second project");
    let args = json!({"connector_resource": PROJECT_RESOURCE, "project_scope": PROJECT_SCOPE});
    let resp = fixture
        .post(
            TOKEN_A,
            pin_call(
                TOKEN_A,
                1,
                "select_project",
                args.clone(),
                None,
                Some("pin-original"),
            ),
        )
        .await;
    assert_eq!(resp["result"]["isError"].as_bool(), Some(false));
    let s1 = structured(&resp);
    assert!(
        s1.get("selection_id").is_none(),
        "legacy must not have selection_id"
    );
    let args2 =
        json!({"connector_resource": PROJECT_RESOURCE, "project_scope": "project-scope-second"});
    let resp2 = fixture
        .post(
            TOKEN_A,
            pin_call(
                TOKEN_A,
                2,
                "select_project",
                args2,
                None,
                Some("pin-original"),
            ),
        )
        .await;
    assert_eq!(resp2["result"]["isError"].as_bool(), Some(true));
    let msg = resp2["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(msg.contains("different project thread"), "got: {msg}");
    let info = fixture
        .post(
            TOKEN_A,
            pin_call(
                TOKEN_A,
                3,
                "project_info",
                json!({}),
                None,
                Some("pin-original"),
            ),
        )
        .await;
    let s3 = structured(&info);
    assert_eq!(s3["thread_id"], PROJECT_THREAD);
    let resp4 = fixture.post(TOKEN_A, pin_call(TOKEN_A, 4, "select_project", json!({"connector_resource": PROJECT_RESOURCE, "project_scope": "project-scope-second"}), None, Some("pin-fresh"))).await;
    assert_eq!(resp4["result"]["isError"].as_bool(), Some(false));
    let s4 = structured(&resp4);
    assert_eq!(s4["thread_id"], "thread-second");
    drop(bridge);
    fixture.shutdown.cancel();
}
