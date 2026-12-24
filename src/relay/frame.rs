//! Binary frames on the device link (all integers big-endian), mirroring
//! `relay/relay.js`. MCP bodies travel as raw bytes in both directions, so
//! the relay never parses or re-encodes them.
//!
//! - call   (relay -> clodex): `1 | id[8] | u32 header_len | header JSON | body`
//! - reply  (clodex -> relay): `2 | id[8] | u16 status | u32 header_len | header JSON | body`
//! - cancel (relay -> clodex): `3 | id[8]`
//! - upload (relay -> clodex): `4 | link id[32]`, a file is arriving for a
//!   ReceiveFile link (its bytes travel over HTTPS, not this link)
//!
//! The call header JSON holds the forwarded request headers (`mcp-*`,
//! `accept`, `content-type`, ...); the reply header JSON holds `content-type`.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

pub const CALL: u8 = 1;
pub const REPLY: u8 = 2;
pub const CANCEL: u8 = 3;
pub const UPLOAD: u8 = 4;

pub type CallId = [u8; 8];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    Call {
        id: CallId,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    },
    Cancel {
        id: CallId,
    },
    Upload {
        id: [u8; 32],
    },
}

fn id_at(bytes: &[u8]) -> CallId {
    let mut id = [0u8; 8];
    id.copy_from_slice(&bytes[1..9]);
    id
}

pub fn decode(bytes: &[u8]) -> Result<Inbound> {
    match bytes.first() {
        Some(&CALL) if bytes.len() >= 13 => {
            let header_len = u32::from_be_bytes(bytes[9..13].try_into()?) as usize;
            let Some(header) = bytes.get(13..13 + header_len) else {
                bail!("truncated call frame");
            };
            let headers: BTreeMap<String, String> = serde_json::from_slice(header)?;
            Ok(Inbound::Call {
                id: id_at(bytes),
                headers,
                body: bytes[13 + header_len..].to_vec(),
            })
        }
        Some(&CANCEL) if bytes.len() == 9 => Ok(Inbound::Cancel { id: id_at(bytes) }),
        Some(&UPLOAD) if bytes.len() == 33 => Ok(Inbound::Upload {
            id: bytes[1..].try_into()?,
        }),
        Some(kind) => bail!("unexpected frame type {kind} ({} bytes)", bytes.len()),
        None => bail!("empty frame"),
    }
}

pub fn encode_reply(id: &CallId, status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let header = serde_json::json!({ "content-type": content_type }).to_string();
    let mut out = Vec::with_capacity(15 + header.len() + body.len());
    out.push(REPLY);
    out.extend_from_slice(id);
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(&(header.len() as u32).to_be_bytes());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body);
    out
}

/// Build a call frame the way the relay does (used by tests and the fake relay).
pub fn encode_call(id: &CallId, headers: &BTreeMap<String, String>, body: &[u8]) -> Vec<u8> {
    let header = serde_json::to_vec(headers).expect("headers serialize");
    let mut out = Vec::with_capacity(13 + header.len() + body.len());
    out.push(CALL);
    out.extend_from_slice(id);
    out.extend_from_slice(&(header.len() as u32).to_be_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(body);
    out
}

/// Split a reply frame (used by tests and the fake relay).
pub fn decode_reply(bytes: &[u8]) -> Result<(CallId, u16, String, Vec<u8>)> {
    if bytes.len() < 15 || bytes[0] != REPLY {
        bail!("not a reply frame");
    }
    let status = u16::from_be_bytes(bytes[9..11].try_into()?);
    let header_len = u32::from_be_bytes(bytes[11..15].try_into()?) as usize;
    let Some(header) = bytes.get(15..15 + header_len) else {
        bail!("truncated reply frame");
    };
    let header: serde_json::Value = serde_json::from_slice(header)?;
    Ok((
        id_at(bytes),
        status,
        header["content-type"].as_str().unwrap_or("").to_owned(),
        bytes[15 + header_len..].to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_and_replies_round_trip() {
        let id = [1, 2, 3, 4, 5, 6, 7, 8];
        let headers = BTreeMap::from([("mcp-method".to_owned(), "tools/call".to_owned())]);
        let body = br#"{"jsonrpc":"2.0","id":1}"#;
        let frame = encode_call(&id, &headers, body);
        assert_eq!(
            decode(&frame).unwrap(),
            Inbound::Call {
                id,
                headers,
                body: body.to_vec()
            }
        );
        let reply = encode_reply(&id, 200, "application/json", b"{}");
        assert_eq!(
            decode_reply(&reply).unwrap(),
            (id, 200, "application/json".to_owned(), b"{}".to_vec())
        );
        let mut cancel = vec![CANCEL];
        cancel.extend_from_slice(&id);
        assert_eq!(decode(&cancel).unwrap(), Inbound::Cancel { id });
    }

    #[test]
    fn rejects_malformed_frames() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[CALL, 0, 0]).is_err());
        let mut truncated = vec![CALL];
        truncated.extend_from_slice(&[0; 8]);
        truncated.extend_from_slice(&100u32.to_be_bytes());
        assert!(decode(&truncated).is_err());
        assert!(decode(&[9; 20]).is_err());
        assert!(decode_reply(&[REPLY; 5]).is_err());
    }
}
