use cdr_remote_protocol::message::{BridgeResult, GatewayCommand};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::BridgeBroker;
use super::error::BrokerError;
use super::model::SessionRoute;
use super::state::PendingRequest;

impl BridgeBroker {
    pub(super) async fn dispatch_on_route(
        &self,
        route: &SessionRoute,
        command: GatewayCommand,
    ) -> Result<BridgeResult, BrokerError> {
        self.dispatch_on_route_cancellable(route, command, CancellationToken::new())
            .await
    }

    pub(super) async fn dispatch_on_route_cancellable(
        &self,
        route: &SessionRoute,
        command: GatewayCommand,
        cancellation: CancellationToken,
    ) -> Result<BridgeResult, BrokerError> {
        let request_id = command.request_id().to_owned();
        let (commands, connection_id) = self.reserve_route(route, &cancellation).await?;
        let permit = tokio::select! {
            result = tokio::time::timeout(self.request_timeout, commands.reserve_owned()) => {
                result.map_err(|_| BrokerError::ResponseTimeout)?
            }
            () = cancellation.cancelled() => return Err(BrokerError::Cancelled),
        };
        let Ok(permit) = permit else {
            return Err(BrokerError::BridgeUnavailable);
        };
        let response_rx = self
            .accept_reserved_route(
                route,
                connection_id,
                request_id.clone(),
                permit,
                command,
                &cancellation,
            )
            .await?;
        self.await_route_response(request_id, response_rx, &cancellation)
            .await
    }

    async fn reserve_route(
        &self,
        route: &SessionRoute,
        cancellation: &CancellationToken,
    ) -> Result<(mpsc::Sender<GatewayCommand>, Uuid), BrokerError> {
        if cancellation.is_cancelled() {
            return Err(BrokerError::Cancelled);
        }
        let mut state = self.state.lock().await;
        if cancellation.is_cancelled() {
            return Err(BrokerError::Cancelled);
        }
        state.prune_expired_routes(chrono::Utc::now());
        let current = state
            .sessions
            .get(&route.session)
            .filter(|value| value.computer_session_id == route.computer_session_id)
            .ok_or(BrokerError::ActiveSelectionMissing)?;
        let (commands, connection_id) = state
            .devices
            .get(&current.device_id)
            .map(|connection| (connection.commands.clone(), connection.connection_id))
            .ok_or(BrokerError::BridgeUnavailable)?;
        Ok((commands, connection_id))
    }

    async fn accept_reserved_route(
        &self,
        route: &SessionRoute,
        connection_id: Uuid,
        request_id: String,
        permit: mpsc::OwnedPermit<GatewayCommand>,
        command: GatewayCommand,
        cancellation: &CancellationToken,
    ) -> Result<oneshot::Receiver<BridgeResult>, BrokerError> {
        let (response, response_rx) = oneshot::channel();
        let mut state = self.state.lock().await;
        if cancellation.is_cancelled() {
            return Err(BrokerError::Cancelled);
        }
        state.prune_expired_routes(chrono::Utc::now());
        let current = state
            .sessions
            .get(&route.session)
            .filter(|value| value.computer_session_id == route.computer_session_id)
            .ok_or(BrokerError::ActiveSelectionMissing)?;
        if current.device_id != route.device_id
            || state
                .devices
                .get(&current.device_id)
                .is_none_or(|connection| connection.connection_id != connection_id)
        {
            return Err(BrokerError::BridgeUnavailable);
        }
        state.pending.insert(
            request_id,
            PendingRequest {
                computer_session_id: route.computer_session_id.clone(),
                device_id: route.device_id.clone(),
                connection_id,
                response,
            },
        );
        let _ = permit.send(command);
        Ok(response_rx)
    }

    async fn await_route_response(
        &self,
        request_id: String,
        mut response_rx: oneshot::Receiver<BridgeResult>,
        cancellation: &CancellationToken,
    ) -> Result<BridgeResult, BrokerError> {
        let response_result = tokio::select! {
            biased;
            result = tokio::time::timeout(self.request_timeout, &mut response_rx) => result,
            () = cancellation.cancelled() => {
                return self.resolve_after_cancel(&request_id, &mut response_rx).await;
            }
        };
        match response_result {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(BrokerError::OutcomeUnknown),
            Err(_) => {
                self.resolve_after_cancel(&request_id, &mut response_rx)
                    .await
            }
        }
    }

    async fn resolve_after_cancel(
        &self,
        request_id: &str,
        response_rx: &mut oneshot::Receiver<BridgeResult>,
    ) -> Result<BridgeResult, BrokerError> {
        let mut state = self.state.lock().await;
        state.pending.remove(request_id);
        match response_rx.try_recv() {
            Ok(result) => Ok(result),
            Err(_) => Err(BrokerError::OutcomeUnknown),
        }
    }

    pub(super) async fn remove_route_if_current(&self, route: &SessionRoute) {
        let mut state = self.state.lock().await;
        if state
            .sessions
            .get(&route.session)
            .is_some_and(|value| value.computer_session_id == route.computer_session_id)
        {
            state.sessions.remove(&route.session);
            state
                .pending
                .retain(|_, pending| pending.computer_session_id != route.computer_session_id);
        }
        state
            .dormant
            .retain(|_, dormant| dormant.route.computer_session_id != route.computer_session_id);
    }
}

pub(super) fn require_session_result(result: BridgeResult) -> Result<(), BrokerError> {
    match result {
        BridgeResult::ProjectSessionResult { .. } => Ok(()),
        BridgeResult::OperationError { message, .. } => Err(BrokerError::RemoteOperation(message)),
        _ => Err(BrokerError::WrongResultType),
    }
}

pub(super) fn request_id() -> String {
    Uuid::new_v4().simple().to_string()
}
