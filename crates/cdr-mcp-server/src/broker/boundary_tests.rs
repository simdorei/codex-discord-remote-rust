use std::time::Duration;

use cdr_remote_protocol::message::{BridgeResult, ReadFileOutput};
use chrono::{TimeDelta, Utc};
use tokio_util::sync::CancellationToken;

use super::BrokerError;
use super::test_support::{CHAT, OWNER, activate_project, pending, setup};

#[tokio::test]
async fn confirmed_reply_wins_cancellation_mutex_boundary() {
    assert_confirmed_reply(true).await;
}

#[tokio::test]
async fn confirmed_reply_wins_timeout_mutex_boundary() {
    assert_confirmed_reply(false).await;
}

async fn assert_confirmed_reply(cancelled: bool) {
    let (broker, mut bridge) = setup(Duration::from_millis(50)).await;
    let token = CancellationToken::new();
    let mut read = Box::pin(broker.read_file(
        CHAT,
        OWNER,
        "read".into(),
        "file".into(),
        1,
        10,
        token.clone(),
    ));
    pending(read.as_mut());
    let command = bridge.commands.try_recv().expect("read");
    let output = ReadFileOutput {
        path: "file".into(),
        content: "confirmed".into(),
        sha256: "a".repeat(64),
        start_line: 1,
        end_line: 1,
        total_lines: 1,
        truncated: false,
        redacted: false,
    };
    let guard = broker.state.lock().await;
    let mut completion = Box::pin(broker.complete(
        bridge.identity(),
        BridgeResult::ReadFileResult {
            request_id: command.request_id().to_owned(),
            output: output.clone(),
        },
    ));
    // Queue completion first, then cancellation/timeout cleanup, on the same held mutex.
    pending(completion.as_mut());
    if cancelled {
        token.cancel();
    } else {
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    pending(read.as_mut());
    drop(guard);
    tokio::time::timeout(Duration::from_secs(1), completion)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), read)
            .await
            .unwrap()
            .unwrap(),
        output
    );
}

#[tokio::test]
async fn expiry_blocks_a_command_waiting_for_queue_capacity() {
    let (broker, mut bridge) = setup(Duration::from_secs(10)).await;
    activate_project(&broker, &mut bridge, CHAT).await;
    let mut accepted = Vec::new();
    for index in 0..32 {
        let mut read = Box::pin(broker.read_file(
            CHAT,
            OWNER,
            format!("accepted-{index}"),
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
    let mut waiting = Box::pin(broker.read_file(
        CHAT,
        OWNER,
        "waiting-33".into(),
        "file".into(),
        1,
        10,
        CancellationToken::new(),
    ));
    pending(waiting.as_mut());
    broker
        .state
        .lock()
        .await
        .sessions
        .get_mut(CHAT)
        .unwrap()
        .expires_at = Utc::now() - TimeDelta::seconds(1);
    assert_ne!(
        bridge.commands.try_recv().unwrap().request_id(),
        "waiting-33"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap_err(),
        BrokerError::ActiveSelectionMissing
    );
    for read in accepted {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), read)
                .await
                .unwrap()
                .unwrap_err(),
            BrokerError::OutcomeUnknown
        );
    }
    for _ in 0..31 {
        assert_ne!(
            bridge.commands.try_recv().unwrap().request_id(),
            "waiting-33"
        );
    }
    assert!(bridge.commands.try_recv().is_err());
}
