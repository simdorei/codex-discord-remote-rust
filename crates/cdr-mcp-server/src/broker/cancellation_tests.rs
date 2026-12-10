use std::time::Duration;

use cdr_remote_protocol::message::GatewayCommand;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::BrokerError;
use super::test_support::{CHAT, OWNER, PC, pending, setup};
use crate::mcp_http::{ToolCallContext, ToolDispatcher};
use crate::tool_dispatcher::{BrokerToolDispatcher, PRODUCTION_CONNECTOR_RESOURCE};

const TOOLS: [&str; 4] = [
    "select_project",
    "select_device",
    "set_working_directory",
    "project_info",
];

fn context(cancellation: CancellationToken) -> ToolCallContext {
    ToolCallContext {
        session: CHAT.into(),
        subject: OWNER.into(),
        request_id: "call".into(),
        cancellation,
    }
}

fn arguments(tool: &str) -> Map<String, Value> {
    match tool {
        "select_project" => json!({"project_scope":"scope","connector_resource":PRODUCTION_CONNECTOR_RESOURCE}),
        "select_device" => json!({"device_id":PC,"working_directory":"/new","connector_resource":PRODUCTION_CONNECTOR_RESOURCE}),
        "set_working_directory" => json!({"working_directory":"/new"}),
        "project_info" => json!({}),
        _ => panic!("unknown fixture tool"),
    }.as_object().unwrap().clone()
}

#[tokio::test]
async fn all_special_tools_preserve_selection_when_precancelled() {
    for tool in TOOLS {
        let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
        let original = broker.state.lock().await.sessions[CHAT]
            .computer_session_id
            .clone();
        let dispatcher =
            BrokerToolDispatcher::new(broker.clone(), PRODUCTION_CONNECTOR_RESOURCE.into());
        let token = CancellationToken::new();
        token.cancel();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            dispatcher.dispatch(context(token), tool.into(), arguments(tool)),
        )
        .await
        .unwrap();
        assert_eq!(
            result.unwrap_err(),
            BrokerError::Cancelled.to_string(),
            "{tool}"
        );
        assert_eq!(
            broker.state.lock().await.sessions[CHAT].computer_session_id,
            original
        );
        assert!(bridge.commands.try_recv().is_err());
    }
}

#[tokio::test]
async fn selector_cancellation_completes_while_selection_mutex_is_held() {
    for tool in &TOOLS[..3] {
        let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
        let original = broker.state.lock().await.sessions[CHAT]
            .computer_session_id
            .clone();
        let dispatcher =
            BrokerToolDispatcher::new(broker.clone(), PRODUCTION_CONNECTOR_RESOURCE.into());
        let token = CancellationToken::new();
        let guard = broker.selection.lock().await;
        let mut call = dispatcher.dispatch(context(token.clone()), (*tool).into(), arguments(tool));
        pending(call.as_mut());
        token.cancel();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), call)
                .await
                .unwrap()
                .unwrap_err(),
            BrokerError::Cancelled.to_string()
        );
        assert_eq!(
            broker.state.lock().await.sessions[CHAT].computer_session_id,
            original
        );
        assert!(bridge.commands.try_recv().is_err());
        drop(guard);
    }
}

#[tokio::test]
async fn selector_cancelled_during_admission_never_enqueues_activation() {
    let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
    let mut accepted = Vec::new();
    for index in 0..32 {
        let mut read = Box::pin(broker.read_file(
            CHAT,
            OWNER,
            format!("read-{index}"),
            "file".into(),
            1,
            10,
            CancellationToken::new(),
        ));
        pending(read.as_mut());
        accepted.push(read);
        tokio::task::yield_now().await;
    }
    assert_eq!(bridge.commands.len(), 32);
    let dispatcher =
        BrokerToolDispatcher::new(broker.clone(), PRODUCTION_CONNECTOR_RESOURCE.into());
    let token = CancellationToken::new();
    let mut call = dispatcher.dispatch(
        context(token.clone()),
        "select_device".into(),
        arguments("select_device"),
    );
    pending(call.as_mut());
    token.cancel();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), call)
            .await
            .unwrap()
            .unwrap_err(),
        BrokerError::Cancelled.to_string()
    );
    assert!(!broker.state.lock().await.sessions.contains_key(CHAT));
    for read in accepted {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), read)
                .await
                .unwrap()
                .unwrap_err(),
            BrokerError::OutcomeUnknown
        );
    }
    for _ in 0..32 {
        assert!(matches!(
            bridge.commands.try_recv().unwrap(),
            GatewayCommand::ReadFile { .. }
        ));
    }
    assert!(bridge.commands.try_recv().is_err());
}

#[tokio::test]
async fn accepted_special_tools_report_unknown_once_when_cancelled() {
    for tool in TOOLS {
        let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
        let original = broker.state.lock().await.sessions[CHAT]
            .computer_session_id
            .clone();
        let dispatcher =
            BrokerToolDispatcher::new(broker.clone(), PRODUCTION_CONNECTOR_RESOURCE.into());
        let token = CancellationToken::new();
        let mut call = dispatcher.dispatch(context(token.clone()), tool.into(), arguments(tool));
        pending(call.as_mut());
        let command = bridge.commands.try_recv().expect("one accepted command");
        assert!(matches!(
            command,
            GatewayCommand::DeviceSession { .. }
                | GatewayCommand::ProjectSession { .. }
                | GatewayCommand::ProjectInfo { .. }
        ));
        token.cancel();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), call)
                .await
                .unwrap()
                .unwrap_err(),
            BrokerError::OutcomeUnknown.to_string(),
            "{tool}"
        );
        let state = broker.state.lock().await;
        if tool == "project_info" {
            assert_eq!(state.sessions[CHAT].computer_session_id, original);
        } else {
            assert!(!state.sessions.contains_key(CHAT));
        }
        assert!(bridge.commands.try_recv().is_err());
    }
}
