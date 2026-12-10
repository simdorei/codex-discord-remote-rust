use serde_json::{Map, Value};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedIdentity {
    pub session: String,
    pub selection_id: Option<String>,
}

pub fn resolve_identity(
    metadata: Option<&Value>,
    arguments: &mut Map<String, Value>,
    tool: &str,
    principal: &str,
) -> Result<ResolvedIdentity, String> {
    let selection_id = match arguments.remove("selection_id") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                format!(
                    "The {tool} argument selection_id must be a 32 character hexadecimal string."
                )
            })?;
            if text.len() != 32 || !text.bytes().all(is_hex_digit) {
                return Err(format!(
                    "The {tool} argument selection_id must be a 32 character hexadecimal string."
                ));
            }
            Some(text.to_owned())
        }
    };
    if matches!(tool, "list_devices" | "capability_inventory") {
        return Ok(ResolvedIdentity {
            session: String::new(),
            selection_id: None,
        });
    }
    if let Some(session) = metadata {
        let session = session
            .as_str()
            .filter(|session| !session.is_empty())
            .ok_or_else(|| {
                "The openai/session metadata value must be a non-empty string.".to_owned()
            })?;
        if selection_id.is_some() {
            return Err(
                "The selection_id argument cannot be combined with openai/session metadata."
                    .to_owned(),
            );
        }
        return Ok(ResolvedIdentity {
            session: session.to_owned(),
            selection_id: None,
        });
    }
    let selection_id = if matches!(tool, "select_device" | "select_project") {
        selection_id.unwrap_or_else(|| Uuid::new_v4().simple().to_string())
    } else {
        selection_id.ok_or_else(|| {
            format!("The {tool} tool requires a selection_id from select_device or select_project.")
        })?
    };
    Ok(ResolvedIdentity {
        session: format!("mcp-selection:{principal}:{selection_id}"),
        selection_id: Some(selection_id),
    })
}

fn is_hex_digit(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
}
