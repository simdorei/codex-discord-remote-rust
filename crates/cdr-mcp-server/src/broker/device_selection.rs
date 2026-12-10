use cdr_remote_protocol::message::GatewayCommand;
use chrono::{TimeDelta, Utc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::BridgeBroker;
use super::dispatch::{request_id, require_session_result};
use super::error::BrokerError;
use super::model::{DeviceSelection, SelectionTarget, SessionRoute};

const DEVICE_THREAD_ID: &str = "codex-device-control";
const DEVICE_ROUTE_TTL_SECONDS: i64 = 1_800;

impl BridgeBroker {
    pub async fn select_device(
        &self,
        session: &str,
        subject: &str,
        device_id: &str,
        working_directory: &str,
    ) -> Result<DeviceSelection, BrokerError> {
        self.select_device_cancellable(
            session,
            subject,
            device_id,
            working_directory,
            CancellationToken::new(),
        )
        .await
    }

    pub async fn select_device_cancellable(
        &self,
        session: &str,
        subject: &str,
        device_id: &str,
        working_directory: &str,
        cancellation: CancellationToken,
    ) -> Result<DeviceSelection, BrokerError> {
        validate_directory(working_directory)?;
        let _selection = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(BrokerError::Cancelled),
            guard = self.selection.lock() => guard,
        };
        let route = self
            .prepare_device_route(
                session,
                subject,
                device_id,
                working_directory,
                &cancellation,
            )
            .await?;
        self.activate_device_route(&route, cancellation).await?;
        Ok(device_selection(&route))
    }

    pub async fn set_working_directory(
        &self,
        session: &str,
        subject: &str,
        working_directory: &str,
    ) -> Result<DeviceSelection, BrokerError> {
        self.set_working_directory_cancellable(
            session,
            subject,
            working_directory,
            CancellationToken::new(),
        )
        .await
    }

    pub async fn set_working_directory_cancellable(
        &self,
        session: &str,
        subject: &str,
        working_directory: &str,
        cancellation: CancellationToken,
    ) -> Result<DeviceSelection, BrokerError> {
        validate_directory(working_directory)?;
        let _selection = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(BrokerError::Cancelled),
            guard = self.selection.lock() => guard,
        };
        let current = self.active_route(session, subject).await?;
        if !matches!(current.target, SelectionTarget::Device { .. }) {
            return Err(BrokerError::ActiveSelectionMissing);
        }
        let route = self
            .prepare_device_route(
                session,
                subject,
                &current.device_id,
                working_directory,
                &cancellation,
            )
            .await?;
        self.activate_device_route(&route, cancellation).await?;
        Ok(device_selection(&route))
    }

    pub async fn device_info(
        &self,
        session: &str,
        subject: &str,
    ) -> Result<DeviceSelection, BrokerError> {
        let route = self.active_route(session, subject).await?;
        if !matches!(route.target, SelectionTarget::Device { .. }) {
            return Err(BrokerError::ActiveSelectionMissing);
        }
        Ok(device_selection(&route))
    }

    async fn prepare_device_route(
        &self,
        session: &str,
        subject: &str,
        device_id: &str,
        working_directory: &str,
        cancellation: &CancellationToken,
    ) -> Result<SessionRoute, BrokerError> {
        let mut state = self.state.lock().await;
        if cancellation.is_cancelled() {
            return Err(BrokerError::Cancelled);
        }
        if !state.devices.contains_key(device_id) {
            return Err(BrokerError::BridgeUnavailable);
        }
        if let Some(existing) = state.sessions.get(session)
            && existing.subject != subject
        {
            return Err(BrokerError::PrincipalMismatch);
        }
        let key = (device_id.to_owned(), DEVICE_THREAD_ID.to_owned());
        let generation = state.generations.get(&key).copied().unwrap_or(0) + 1;
        state.generations.insert(key, generation);
        let route = SessionRoute {
            session: session.to_owned(),
            subject: subject.to_owned(),
            device_id: device_id.to_owned(),
            thread_id: DEVICE_THREAD_ID.to_owned(),
            computer_session_id: Uuid::new_v4().simple().to_string(),
            generation,
            expires_at: Utc::now() + TimeDelta::seconds(DEVICE_ROUTE_TTL_SECONDS),
            target: SelectionTarget::Device {
                working_directory: working_directory.to_owned(),
            },
        };
        state.replace_route(route.clone());
        Ok(route)
    }

    async fn activate_device_route(
        &self,
        route: &SessionRoute,
        cancellation: CancellationToken,
    ) -> Result<(), BrokerError> {
        let SelectionTarget::Device { working_directory } = &route.target else {
            return Err(BrokerError::ActiveSelectionMissing);
        };
        let command = GatewayCommand::DeviceSession {
            request_id: request_id(),
            thread_id: route.thread_id.clone(),
            deadline_at: cdr_core::deadline::default_request_deadline(),
            computer_session_id: route.computer_session_id.clone(),
            computer_session_generation: route.generation,
            working_directory: working_directory.clone(),
            expires_at: route.expires_at,
        };
        let result = self
            .dispatch_on_route_cancellable(route, command, cancellation)
            .await
            .and_then(require_session_result);
        if result.is_err() {
            self.remove_route_if_current(route).await;
        }
        result
    }
}

fn device_selection(route: &SessionRoute) -> DeviceSelection {
    let SelectionTarget::Device { working_directory } = &route.target else {
        unreachable!("device selection requires a device route")
    };
    DeviceSelection {
        device_id: route.device_id.clone(),
        working_directory: working_directory.clone(),
        expires_at: route.expires_at,
    }
}

fn validate_directory(value: &str) -> Result<(), BrokerError> {
    if value.is_empty() || value.len() > 1_000 {
        Err(BrokerError::InvalidRequest(
            "working_directory must contain 1 to 1000 characters".into(),
        ))
    } else {
        Ok(())
    }
}
