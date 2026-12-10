use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Waker};
use std::time::Duration;

use cdr_remote_protocol::message::BridgeResult;
use chrono::{TimeDelta, Utc};

use super::{BridgeAttachment, BridgeBroker, ProjectRegistration};

pub(super) const CHAT: &str = "chat";
pub(super) const OWNER: &str = "owner";
pub(super) const PC: &str = "pc";

pub(super) fn pending<F: Future + ?Sized>(mut future: Pin<&mut F>) {
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

pub(super) fn registration() -> ProjectRegistration {
    ProjectRegistration {
        project_scope: "scope".into(),
        binding_id: "binding".into(),
        thread_id: "thread".into(),
        project_name: "Test".into(),
        expires_at: Utc::now() + TimeDelta::minutes(5),
    }
}

pub(super) async fn activate_device(
    broker: &BridgeBroker,
    bridge: &mut BridgeAttachment,
    session: &str,
    device: &str,
) {
    let mut selected = Box::pin(broker.select_device(session, OWNER, device, "/old"));
    pending(selected.as_mut());
    acknowledge(broker, bridge).await;
    selected.await.expect("device selection");
}

pub(super) async fn activate_project(
    broker: &BridgeBroker,
    bridge: &mut BridgeAttachment,
    session: &str,
) {
    let mut selected = Box::pin(broker.select_project(session, OWNER, "scope"));
    pending(selected.as_mut());
    acknowledge(broker, bridge).await;
    selected.await.expect("project selection");
}

async fn acknowledge(broker: &BridgeBroker, bridge: &mut BridgeAttachment) {
    let command = bridge.commands.try_recv().expect("activation command");
    broker
        .complete(
            bridge.identity(),
            BridgeResult::ProjectSessionResult {
                request_id: command.request_id().to_owned(),
            },
        )
        .await;
}

pub(super) async fn setup(timeout: Duration) -> (BridgeBroker, BridgeAttachment) {
    let broker = BridgeBroker::new(timeout);
    let mut bridge = broker.attach(PC).await;
    broker
        .upsert(bridge.identity(), registration())
        .await
        .expect("register");
    activate_device(&broker, &mut bridge, CHAT, PC).await;
    (broker, bridge)
}
