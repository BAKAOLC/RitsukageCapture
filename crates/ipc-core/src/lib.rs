use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use thiserror::Error;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub id: String,
    pub command: String,
    pub parameters: serde_json::Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub id: String,
    pub ok: bool,
    pub message: String,
    pub data: Option<serde_json::Value>,
}
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("{}: {}", tr!(invalid_ipc_request), .0)]
    Invalid(String),
    #[error("{}: {}", tr!(ipc_transport_unavailable), .0)]
    Unavailable(String),
}
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

pub fn validate_request(request: &IpcRequest) -> Result<(), IpcError> {
    if request.id.trim().is_empty() {
        return Err(IpcError::Invalid(tr!(ipc_request_id_required).into()));
    }
    if request.command.trim().is_empty() {
        return Err(IpcError::Invalid(tr!(ipc_request_command_required).into()));
    }
    Ok(())
}

pub fn decode_request(bytes: &[u8]) -> Result<IpcRequest, IpcError> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::Invalid(tr!(ipc_request_too_large).into()));
    }
    let request = serde_json::from_slice(bytes).map_err(|e| IpcError::Invalid(e.to_string()))?;
    validate_request(&request)?;
    Ok(request)
}

pub fn encode_request(request: &IpcRequest) -> Result<Vec<u8>, IpcError> {
    validate_request(request)?;
    let bytes = serde_json::to_vec(request).map_err(|e| IpcError::Invalid(e.to_string()))?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::Invalid(tr!(ipc_request_too_large).into()));
    }
    Ok(bytes)
}

pub fn encode_response(response: &IpcResponse) -> Result<Vec<u8>, IpcError> {
    let bytes = serde_json::to_vec(response).map_err(|e| IpcError::Invalid(e.to_string()))?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::Invalid(tr!(ipc_response_too_large).into()));
    }
    Ok(bytes)
}

pub fn decode_response(bytes: &[u8]) -> Result<IpcResponse, IpcError> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::Invalid(tr!(ipc_response_too_large).into()));
    }
    serde_json::from_slice(bytes).map_err(|e| IpcError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip_validates_identity() {
        let request = IpcRequest {
            id: "42".into(),
            command: "diagnostics".into(),
            parameters: serde_json::json!({"verbose": true}),
        };
        let bytes = encode_request(&request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap().id, "42");
    }

    #[test]
    fn rejects_missing_command() {
        let error = decode_request(br#"{"id":"1","command":"","parameters":{}}"#).unwrap_err();
        assert!(matches!(error, IpcError::Invalid(_)));
    }
}
pub mod local;
