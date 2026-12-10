use std::time::Duration;

use cdr_remote_protocol::message::{BridgeResult, ProjectInfoOutput};
use chrono::{TimeDelta, Utc};
use tokio_util::sync::CancellationToken;

use super::BrokerError;
use super::test_support::{
    CHAT, OWNER, PC, activate_device, activate_project, pending, registration, setup,
};

#[tokio::test]
async fn failed_device_activation_retires_the_unconfirmed_route() {
    for directory in [false, true] {
        for operation_error in [false, true] {
            let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
            let mut selection = Box::pin(async {
                if directory {
                    broker.set_working_directory(CHAT, OWNER, "/new").await
                } else {
                    broker.select_device(CHAT, OWNER, PC, "/new").await
                }
            });
            pending(selection.as_mut());
            let command = bridge.commands.try_recv().expect("activation");
            let request_id = command.request_id().to_owned();
            let result = if operation_error {
                BridgeResult::OperationError {
                    request_id,
                    error_code: "denied".into(),
                    message: "denied".into(),
                }
            } else {
                BridgeResult::ProjectInfoResult {
                    request_id,
                    output: ProjectInfoOutput {
                        root: "/new".into(),
                        thread_id: "thread".into(),
                    },
                }
            };
            broker.complete(bridge.identity(), result).await;
            assert_eq!(
                selection.await.unwrap_err(),
                if operation_error {
                    BrokerError::RemoteOperation("denied".into())
                } else {
                    BrokerError::WrongResultType
                }
            );
            assert_eq!(
                broker.device_info(CHAT, OWNER).await.unwrap_err(),
                BrokerError::ActiveSelectionMissing
            );
            assert_eq!(
                broker
                    .read_file(
                        CHAT,
                        OWNER,
                        "after".into(),
                        "file".into(),
                        1,
                        10,
                        CancellationToken::new()
                    )
                    .await
                    .unwrap_err(),
                BrokerError::ActiveSelectionMissing
            );
            assert!(bridge.commands.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn dormant_project_cannot_override_new_device_selection() {
    let (broker, mut first) = setup(Duration::from_secs(10)).await;
    activate_project(&broker, &mut first, CHAT).await;
    broker.detach(first.identity()).await;
    let mut other = broker.attach("pc-b").await;
    activate_device(&broker, &mut other, CHAT, "pc-b").await;
    let mut reconnected = broker.attach(PC).await;
    let project = registration();
    broker
        .upsert(reconnected.identity(), project.clone())
        .await
        .unwrap();
    assert!(
        !broker
            .resume_project(reconnected.identity(), &project)
            .await
            .unwrap()
    );
    assert_eq!(
        broker.device_info(CHAT, OWNER).await.unwrap().device_id,
        "pc-b"
    );
    assert!(reconnected.commands.try_recv().is_err());
}

#[tokio::test]
async fn dormant_project_cannot_override_fresh_project_selection() {
    let (broker, mut first) = setup(Duration::from_secs(10)).await;
    activate_project(&broker, &mut first, CHAT).await;
    broker.detach(first.identity()).await;
    let mut reconnected = broker.attach(PC).await;
    let project = registration();
    broker
        .upsert(reconnected.identity(), project.clone())
        .await
        .unwrap();
    activate_project(&broker, &mut reconnected, "fresh").await;
    let winner = broker.state.lock().await.sessions["fresh"]
        .computer_session_id
        .clone();
    assert!(
        !broker
            .resume_project(reconnected.identity(), &project)
            .await
            .unwrap()
    );
    let state = broker.state.lock().await;
    assert_eq!(state.sessions["fresh"].computer_session_id, winner);
    assert!(!state.sessions.contains_key(CHAT));
    assert!(reconnected.commands.try_recv().is_err());
}

#[tokio::test]
async fn changed_project_binding_retires_accepted_read() {
    let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
    activate_project(&broker, &mut bridge, CHAT).await;
    let mut read = Box::pin(broker.read_file(
        CHAT,
        OWNER,
        "read".into(),
        "file".into(),
        1,
        10,
        CancellationToken::new(),
    ));
    pending(read.as_mut());
    assert_eq!(bridge.commands.try_recv().unwrap().request_id(), "read");
    let mut changed = registration();
    changed.binding_id = "replacement".into();
    broker.upsert(bridge.identity(), changed).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), read)
            .await
            .unwrap()
            .unwrap_err(),
        BrokerError::OutcomeUnknown
    );
    assert!(bridge.commands.try_recv().is_err());
}

#[tokio::test]
async fn observed_expiry_retires_accepted_read() {
    let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
    let mut read = Box::pin(broker.read_file(
        CHAT,
        OWNER,
        "read".into(),
        "file".into(),
        1,
        10,
        CancellationToken::new(),
    ));
    pending(read.as_mut());
    assert_eq!(bridge.commands.try_recv().unwrap().request_id(), "read");
    broker
        .state
        .lock()
        .await
        .sessions
        .get_mut(CHAT)
        .unwrap()
        .expires_at = Utc::now() - TimeDelta::seconds(1);
    assert_eq!(
        broker.device_info(CHAT, OWNER).await.unwrap_err(),
        BrokerError::ActiveSelectionMissing
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), read)
            .await
            .unwrap()
            .unwrap_err(),
        BrokerError::OutcomeUnknown
    );
    assert!(bridge.commands.try_recv().is_err());
}

#[tokio::test]
async fn unanswered_project_activation_is_not_resumed_after_disconnect() {
    assert_failed_project_is_not_resumed(false).await;
}

#[tokio::test]
async fn rejected_project_activation_is_not_resumed_after_disconnect() {
    assert_failed_project_is_not_resumed(true).await;
}

async fn assert_failed_project_is_not_resumed(confirmed_error: bool) {
    let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
    let mut selection = Box::pin(broker.select_project(CHAT, OWNER, "scope"));
    pending(selection.as_mut());
    let command = bridge
        .commands
        .try_recv()
        .expect("accepted project activation");
    if confirmed_error {
        broker
            .complete(
                bridge.identity(),
                BridgeResult::OperationError {
                    request_id: command.request_id().to_owned(),
                    error_code: "denied".into(),
                    message: "denied".into(),
                },
            )
            .await;
    }
    // Disconnect before the selector is polled again to process the reply or closed waiter.
    broker.detach(bridge.identity()).await;
    assert_eq!(
        selection.await.unwrap_err(),
        if confirmed_error {
            BrokerError::RemoteOperation("denied".into())
        } else {
            BrokerError::OutcomeUnknown
        }
    );
    let mut reconnected = broker.attach(PC).await;
    let project = registration();
    broker
        .upsert(reconnected.identity(), project.clone())
        .await
        .unwrap();
    assert!(
        !tokio::time::timeout(
            Duration::from_secs(1),
            broker.resume_project(reconnected.identity(), &project)
        )
        .await
        .expect("failed activation must not enqueue a resume")
        .unwrap()
    );
    assert_eq!(
        broker.project_info(CHAT, OWNER).await.unwrap_err(),
        BrokerError::ActiveSelectionMissing
    );
    assert!(reconnected.commands.try_recv().is_err());
}
