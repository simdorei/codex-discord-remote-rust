use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::auth::AuthorizedAccess;
use super::identity::resolve_identity;
use super::{DispatchOutput, ToolCallContext, ToolDispatcher, tools};
use crate::capability::required_scopes;

#[derive(Clone)]
pub(super) struct McpGatewayHandler {
    dispatcher: Arc<dyn ToolDispatcher>,
    tools: Arc<Vec<Tool>>,
}

impl McpGatewayHandler {
    pub fn new(dispatcher: Arc<dyn ToolDispatcher>) -> Result<Self, serde_json::Error> {
        Ok(Self {
            dispatcher,
            tools: Arc::new(tools::definitions()?),
        })
    }

    fn visible_error(message: impl Into<String>) -> CallToolResponse {
        CallToolResult::error(vec![ContentBlock::text(message.into())]).into()
    }
}

impl ServerHandler for McpGatewayHandler {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "simdorei-local-project",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Operate the selected local project through its connected agent. \
                 In generic MCP clients, call select_device or select_project first, then \
                 reuse the returned selection_id for later tools in the same conversation only. \
                 Do not reuse selection_id across conversations or clients.",
            )
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|tool| tool.name == name).cloned()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.as_ref().clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        let Some(required) = required_scopes(&name) else {
            return Err(ErrorData::invalid_params("Unknown tool.", None));
        };
        let Some(parts) = context.extensions.get::<Parts>() else {
            return Ok(Self::visible_error("OAuth request context is unavailable."));
        };
        let Some(access) = parts.extensions.get::<AuthorizedAccess>() else {
            return Ok(Self::visible_error("OAuth identity is unavailable."));
        };
        if let Some(missing) = required
            .iter()
            .find(|scope| !access.0.scopes.iter().any(|granted| granted == **scope))
        {
            return Ok(Self::visible_error(format!(
                "OAuth scope {missing} is required."
            )));
        }
        let Some(subject) = access.0.subject.as_deref() else {
            return Ok(Self::visible_error("OAuth subject is unavailable."));
        };
        let principal = principal(subject, &access.0.client_id);
        let mut arguments = request.arguments.unwrap_or_default();
        let identity = match resolve_identity(
            context.meta.get("openai/session"),
            &mut arguments,
            &name,
            &principal,
        ) {
            Ok(identity) => identity,
            Err(message) => return Ok(Self::visible_error(message)),
        };
        let request_id = request_id(&identity.session, &context);
        let call_context = ToolCallContext {
            session: identity.session,
            subject: principal,
            request_id,
            cancellation: context.ct.clone(),
        };
        match self
            .dispatcher
            .dispatch(call_context, name.clone(), arguments)
            .await
        {
            Ok(DispatchOutput::Structured(value)) => Ok(structured_result(
                value,
                identity.selection_id.as_deref(),
                &name,
            )),
            Ok(DispatchOutput::Image { data, mime_type }) => {
                Ok(CallToolResult::success(vec![ContentBlock::image(data, mime_type)]).into())
            }
            Ok(DispatchOutput::ImageWithMetadata {
                data,
                mime_type,
                metadata,
            }) => {
                let mut result = CallToolResult::success(vec![
                    ContentBlock::text(
                        "Use observation_id from structuredContent for exactly one input action within 30 seconds.",
                    ),
                    ContentBlock::image(data, mime_type),
                ]);
                result.structured_content = Some(metadata);
                Ok(result.into())
            }
            Err(message) => Ok(Self::visible_error(message)),
        }
    }
}

fn principal(subject: &str, client_id: &str) -> String {
    hex_digest(format!("{}:{subject}{client_id}", subject.len()).as_bytes())
}

fn request_id(session: &str, context: &RequestContext<RoleServer>) -> String {
    hex_digest(
        format!(
            "{}:{session}:{:?}:{}",
            session.len(),
            context.id,
            Uuid::new_v4()
        )
        .as_bytes(),
    )
}

fn hex_digest(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

fn structured_result(
    value: serde_json::Value,
    selection_id: Option<&str>,
    tool: &str,
) -> CallToolResponse {
    let Some(selection_id) = selection_id else {
        return CallToolResult::structured(value).into();
    };
    if !matches!(
        tool,
        "select_device" | "select_project" | "device_info" | "set_working_directory"
    ) {
        return CallToolResult::structured(value).into();
    }
    let serde_json::Value::Object(mut object) = value else {
        return CallToolResult::structured(value).into();
    };
    object.insert(
        "selection_id".to_owned(),
        serde_json::Value::String(selection_id.to_owned()),
    );
    CallToolResult::structured(serde_json::Value::Object(object)).into()
}
