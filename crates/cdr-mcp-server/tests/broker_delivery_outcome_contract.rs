use std::task::{Context, Poll, Waker};
use std::time::Duration;

use cdr_mcp_server::broker::{BridgeBroker, BridgeIdentity, BrokerError};
use cdr_remote_protocol::message::{BridgeResult, GatewayCommand, ReadFileOutput};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const SESSION: &str = "chat-a";
const SUBJECT: &str = "principal-a";
const DEVICE: &str = "windows-a";
const DIR_A: &str = "C:\\work\\a";
const DIR_B: &str = "C:\\work\\b";
const TIMEOUT: Duration = Duration::from_secs(2);
const QUEUE_CAPACITY: usize = 32;

fn read_file_output(path: &str) -> ReadFileOutput {
    ReadFileOutput {
        path: path.into(),
        content: "line1\nline2\n".into(),
        sha256: "a".repeat(64),
        start_line: 1,
        end_line: 2,
        total_lines: 2,
        truncated: false,
        redacted: false,
    }
}

// Attach exactly one bridge per device and keep its identity for every
// complete()/detach() call so the broker can match the current connection.
async fn attach(
    broker: &BridgeBroker,
    device_id: &str,
) -> (BridgeIdentity, mpsc::Receiver<GatewayCommand>) {
    let bridge = broker.attach(device_id).await;
    let identity = bridge.identity().clone();
    (identity, bridge.commands)
}

// Drive select_device on a spawned task and acknowledge its DeviceSession using
// the identity captured from the single attachment above.
async fn ack_select(
    broker: &BridgeBroker,
    identity: &BridgeIdentity,
    commands: &mut mpsc::Receiver<GatewayCommand>,
    session: &str,
    device_id: &str,
    dir: &str,
) -> tokio::task::JoinHandle<cdr_mcp_server::broker::DeviceSelection> {
    let selector_broker = broker.clone();
    let session = session.to_owned();
    let device_id = device_id.to_owned();
    let dir = dir.to_owned();
    let selector = tokio::spawn(async move {
        selector_broker
            .select_device(&session, SUBJECT, &device_id, &dir)
            .await
            .expect("select device")
    });
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for DeviceSession")
        .expect("command channel closed");
    let request_id = match command {
        GatewayCommand::DeviceSession { request_id, .. } => request_id,
        other => panic!("expected DeviceSession, got {other:?}"),
    };
    broker
        .complete(identity, BridgeResult::ProjectSessionResult { request_id })
        .await;
    selector
}

// Poll the 33rd read once; it must still be pending because the queue is full.
fn poll_pending(mut fut: std::pin::Pin<&mut impl std::future::Future>) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    matches!(fut.as_mut().poll(&mut cx), Poll::Pending)
}

#[tokio::test]
async fn precancel_read_returns_cancelled_and_receiver_stays_empty() {
    let broker = BridgeBroker::new(TIMEOUT);
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    let token = CancellationToken::new();
    token.cancel();
    let result = broker
        .read_file(
            SESSION,
            SUBJECT,
            "req-cancel".into(),
            "f.txt".into(),
            1,
            100,
            token,
        )
        .await;
    assert_eq!(result.unwrap_err(), BrokerError::Cancelled);

    // The precancelled read must never enqueue a command.
    assert!(
        matches!(commands.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "precancelled read must not enqueue a command"
    );
}

#[tokio::test]
async fn cancel_after_enqueue_returns_outcome_unknown_and_never_resends() {
    let broker = BridgeBroker::new(TIMEOUT);
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    let token = CancellationToken::new();
    let read_token = token.clone();
    let read_broker = broker.clone();
    let read = tokio::spawn(async move {
        read_broker
            .read_file(
                SESSION,
                SUBJECT,
                "req-read".into(),
                "f.txt".into(),
                1,
                100,
                read_token,
            )
            .await
    });

    // Observe the enqueued ReadFile command, then cancel after it was queued.
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for ReadFile")
        .expect("command channel closed");
    let request_id = match command {
        GatewayCommand::ReadFile { request_id, .. } => request_id,
        other => panic!("expected ReadFile, got {other:?}"),
    };
    assert_eq!(request_id, "req-read");
    token.cancel();

    let result = read.await.expect("read task join");
    assert_eq!(result.unwrap_err(), BrokerError::OutcomeUnknown);

    // No automatic resend of the same request id may appear.
    let no_resend = tokio::time::timeout(Duration::from_millis(100), commands.recv()).await;
    assert!(
        no_resend.is_err(),
        "no automatic retry command expected after cancellation"
    );
}

#[tokio::test]
async fn detach_after_enqueue_returns_outcome_unknown_and_fresh_receiver_stays_empty() {
    let broker = BridgeBroker::new(TIMEOUT);
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    let read_broker = broker.clone();
    let read = tokio::spawn(async move {
        read_broker
            .read_file(
                SESSION,
                SUBJECT,
                "req-detach".into(),
                "f.txt".into(),
                1,
                100,
                CancellationToken::new(),
            )
            .await
    });

    // Observe the enqueued ReadFile command, then detach the exact identity.
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for ReadFile")
        .expect("command channel closed");
    assert!(matches!(command, GatewayCommand::ReadFile { .. }));
    broker.detach(&identity).await;

    let result = read.await.expect("read task join");
    assert_eq!(result.unwrap_err(), BrokerError::OutcomeUnknown);

    // A fresh attachment for the same device must not replay the old read.
    let (_identity2, mut commands2) = attach(&broker, DEVICE).await;
    assert!(
        matches!(commands2.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "fresh receiver must stay empty after detach"
    );
}

#[tokio::test]
async fn accepted_read_without_reply_times_out_as_outcome_unknown() {
    // A short broker timeout so the accepted-but-unanswered read expires quickly.
    let broker = BridgeBroker::new(Duration::from_millis(100));
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    // Read is accepted and enqueued but never answered.
    let result = broker
        .read_file(
            SESSION,
            SUBJECT,
            "req-timeout".into(),
            "f.txt".into(),
            1,
            100,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(result.unwrap_err(), BrokerError::OutcomeUnknown);

    // The timed-out read must still have been enqueued exactly once.
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for ReadFile")
        .expect("command channel closed");
    let request_id = match command {
        GatewayCommand::ReadFile { request_id, .. } => request_id,
        other => panic!("expected ReadFile, got {other:?}"),
    };
    assert_eq!(request_id, "req-timeout");
    assert!(
        matches!(commands.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "no second command expected after the timed-out read"
    );
}

#[tokio::test]
async fn route_replacement_retires_inflight_read() {
    // Same session and a different session both retire the in-flight read.
    for (case, session) in [("same-session", SESSION), ("different-session", "chat-b")] {
        let broker = BridgeBroker::new(TIMEOUT);
        let (identity, mut commands) = attach(&broker, DEVICE).await;
        ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
            .await
            .await
            .expect("selection task");

        let read_broker = broker.clone();
        let read = tokio::spawn(async move {
            read_broker
                .read_file(
                    SESSION,
                    SUBJECT,
                    "req-old".into(),
                    "f.txt".into(),
                    1,
                    100,
                    CancellationToken::new(),
                )
                .await
        });

        // Observe the enqueued ReadFile command before replacing the route.
        let command = tokio::time::timeout(TIMEOUT, commands.recv())
            .await
            .expect("timed out waiting for ReadFile")
            .expect("command channel closed");
        assert!(matches!(command, GatewayCommand::ReadFile { .. }));

        // Replacement selection retires the old route.
        ack_select(&broker, &identity, &mut commands, session, DEVICE, DIR_B)
            .await
            .await
            .expect("replacement selection task");

        let result = read.await.expect("read task join");
        assert_eq!(
            result.unwrap_err(),
            BrokerError::OutcomeUnknown,
            "case {case}: in-flight read must be retired"
        );
    }
}

#[tokio::test]
async fn confirmed_read_before_route_replacement_stays_successful() {
    let broker = BridgeBroker::new(TIMEOUT);
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    let token = CancellationToken::new();
    let read_token = token.clone();
    let read_broker = broker.clone();
    let read = tokio::spawn(async move {
        read_broker
            .read_file(
                SESSION,
                SUBJECT,
                "req-ok".into(),
                "f.txt".into(),
                1,
                100,
                read_token,
            )
            .await
    });

    // Confirm the ReadFileResult before any route replacement.
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for ReadFile")
        .expect("command channel closed");
    let request_id = match command {
        GatewayCommand::ReadFile { request_id, .. } => request_id,
        other => panic!("expected ReadFile, got {other:?}"),
    };
    broker
        .complete(
            &identity,
            BridgeResult::ReadFileResult {
                request_id,
                output: read_file_output("f.txt"),
            },
        )
        .await;

    // Cancelling the read token after the confirmed result must not disturb it.
    token.cancel();

    // Replacing the route afterwards must not disturb the confirmed result.
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_B)
        .await
        .await
        .expect("replacement selection task");

    let output = read
        .await
        .expect("read task join")
        .expect("read should succeed");
    assert_eq!(output.path, "f.txt");
    assert_eq!(output.content, "line1\nline2\n");
}

#[tokio::test]
async fn full_queue_admission_race_retires_queued_reads_before_drain() {
    // A long broker timeout so retirement is proven by the replacement selection
    // rather than by the broker expiring the queued reads.
    let broker = BridgeBroker::new(Duration::from_secs(10));
    let (identity, mut commands) = attach(&broker, DEVICE).await;
    ack_select(&broker, &identity, &mut commands, SESSION, DEVICE, DIR_A)
        .await
        .await
        .expect("selection task");

    // Fill the queue with QUEUE_CAPACITY pending reads.
    let mut fill_handles = Vec::new();
    for i in 0..QUEUE_CAPACITY {
        let rid = format!("fill-{i}");
        let rb = broker.clone();
        let handle = tokio::spawn(async move {
            rb.read_file(
                SESSION,
                SUBJECT,
                rid,
                "f.txt".into(),
                1,
                100,
                CancellationToken::new(),
            )
            .await
        });
        fill_handles.push(handle);
    }

    // Wait until all QUEUE_CAPACITY commands are queued (bounded, with yields).
    wait_for_full_queue(&mut commands).await;

    // Start the 33rd read; it must be admitted as pending (queue is full).
    let waiting_broker = broker.clone();
    let mut waiting = Box::pin(async move {
        waiting_broker
            .read_file(
                SESSION,
                SUBJECT,
                "waiting-33".into(),
                "f.txt".into(),
                1,
                100,
                CancellationToken::new(),
            )
            .await
    });
    assert!(
        poll_pending(waiting.as_mut()),
        "33rd read must be pending while the queue is full"
    );

    // Replace the route while the queue is full: the old queued reads retire
    // BEFORE we drain, proving retirement is not just a side effect of draining.
    // Only select_device is driven here; the DeviceSession reply is left pending
    // so no ReadFile command can be consumed while the queue is full.
    let replacement_broker = broker.clone();
    let replacement = tokio::spawn(async move {
        replacement_broker
            .select_device(SESSION, SUBJECT, DEVICE, DIR_B)
            .await
    });

    // Every old queued read must resolve to OutcomeUnknown immediately, well
    // before the 10s broker timeout could expire it.
    for handle in fill_handles {
        let result = tokio::time::timeout(TIMEOUT, handle)
            .await
            .expect("fill read task join timeout")
            .expect("fill read task join");
        assert_eq!(result.unwrap_err(), BrokerError::OutcomeUnknown);
    }

    // Now drain the old queued commands; the waiting 33rd read must not appear.
    let mut drained_ids: Vec<String> = Vec::new();
    for _ in 0..QUEUE_CAPACITY {
        let command = tokio::time::timeout(TIMEOUT, commands.recv())
            .await
            .expect("timed out draining queued commands")
            .expect("command channel closed");
        drained_ids.push(match command {
            GatewayCommand::ReadFile { request_id, .. } => request_id,
            other => panic!("expected ReadFile while draining, got {other:?}"),
        });
    }
    assert_eq!(drained_ids.len(), QUEUE_CAPACITY);

    // The waiting 33rd read reports the missing active selection and never enqueues.
    let waiting_result = tokio::time::timeout(TIMEOUT, waiting)
        .await
        .expect("waiting read timeout")
        .unwrap_err();
    assert_eq!(waiting_result, BrokerError::ActiveSelectionMissing);

    // The replacement selection now reaches the bridge; complete it with the
    // current identity so the spawned selector task can finish.
    let command = tokio::time::timeout(TIMEOUT, commands.recv())
        .await
        .expect("timed out waiting for replacement DeviceSession")
        .expect("command channel closed");
    let request_id = match command {
        GatewayCommand::DeviceSession { request_id, .. } => request_id,
        other => panic!("expected DeviceSession, got {other:?}"),
    };
    broker
        .complete(&identity, BridgeResult::ProjectSessionResult { request_id })
        .await;
    replacement
        .await
        .expect("replacement selection task")
        .expect("replacement selection succeeds");

    assert!(
        !drained_ids.iter().any(|id| id == "waiting-33"),
        "waiting-33 must not appear among drained commands"
    );
    assert!(
        matches!(commands.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "receiver must be empty after the replacement selection completes"
    );
}

async fn wait_for_full_queue(commands: &mut mpsc::Receiver<GatewayCommand>) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while commands.len() < QUEUE_CAPACITY {
        assert!(
            tokio::time::Instant::now() < deadline,
            "queue did not fill to {QUEUE_CAPACITY}, len={}",
            commands.len()
        );
        tokio::task::yield_now().await;
    }
}
