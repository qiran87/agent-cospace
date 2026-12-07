//! Versioned wire types shared by the development client and server.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

fn each_message(value: &mut Value, mut visit: impl FnMut(&mut Value)) {
    if let Some(rows) = value.get_mut("mainline").and_then(Value::as_array_mut) {
        for row in rows {
            visit(row);
        }
    }
    if let Some(branches) = value
        .get_mut("sidechain_messages")
        .and_then(Value::as_object_mut)
    {
        for rows in branches.values_mut().filter_map(Value::as_array_mut) {
            for row in rows {
                visit(row);
            }
        }
    }
}

/// Applies the server's attachment policy to the shareable parsed projection.
/// The original raw stream is intentionally untouched by this function.
pub fn project_attachments(
    parsed: &[u8],
    max_bytes: u64,
) -> Result<(Vec<u8>, u32), serde_json::Error> {
    let mut value: Value = serde_json::from_slice(parsed)?;
    let mut excluded = 0u32;
    each_message(&mut value, |message| {
        if let Some(images) = message.get_mut("images").and_then(Value::as_array_mut) {
            images.retain(|image| {
                let allowed = image
                    .get("bytes")
                    .and_then(Value::as_array)
                    .is_none_or(|bytes| bytes.len() as u64 <= max_bytes);
                if !allowed {
                    excluded = excluded.saturating_add(1);
                }
                allowed
            });
        }
    });
    if excluded == 0 {
        return Ok((parsed.to_vec(), 0));
    }
    if excluded > 0 {
        if let Some(root) = value.as_object_mut() {
            let diagnostics = root
                .entry("attachment_diagnostics")
                .or_insert_with(|| serde_json::json!({}));
            if let Some(fields) = diagnostics.as_object_mut() {
                let prior = fields
                    .get("policy_excluded")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                fields.insert(
                    "policy_excluded".into(),
                    Value::from(prior.saturating_add(excluded as u64)),
                );
            }
        }
    }
    Ok((serde_json::to_vec(&value)?, excluded))
}

pub fn has_oversized_attachment(parsed: &[u8], max_bytes: u64) -> Result<bool, serde_json::Error> {
    let mut value: Value = serde_json::from_slice(parsed)?;
    let mut oversized = false;
    each_message(&mut value, |message| {
        if let Some(images) = message.get("images").and_then(Value::as_array) {
            oversized |= images.iter().any(|image| {
                image
                    .get("bytes")
                    .and_then(Value::as_array)
                    .is_some_and(|bytes| bytes.len() as u64 > max_bytes)
            });
        }
    });
    Ok(oversized)
}

#[cfg(test)]
mod attachment_policy_tests {
    use super::*;
    #[test]
    fn projection_omits_only_oversized_preview_and_preserves_diagnostics() {
        let source = br#"{"mainline":[{"images":[{"bytes":[1,2,3]},{"bytes":[4]}]}],"sidechain_messages":{},"attachment_diagnostics":{"unavailable":1}}"#;
        let (projected, count) = project_attachments(source, 2).unwrap();
        assert_eq!(count, 1);
        assert!(!has_oversized_attachment(&projected, 2).unwrap());
        let value: Value = serde_json::from_slice(&projected).unwrap();
        assert_eq!(value["mainline"][0]["images"].as_array().unwrap().len(), 1);
        assert_eq!(value["attachment_diagnostics"]["policy_excluded"], 1);
        assert_eq!(value["attachment_diagnostics"]["unavailable"], 1);
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct ContentStream {
    pub sha256: String,
    pub size_bytes: i64,
    pub chunks: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct ContentManifest {
    pub version: u32,
    pub archive_session_id: String,
    pub source_revision_id: String,
    pub parser_version: String,
    pub raw: ContentStream,
    pub parsed: ContentStream,
}

impl ContentManifest {
    pub fn object_hashes(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.raw
            .chunks
            .iter()
            .chain(&self.parsed.chunks)
            .filter(|hash| seen.insert((*hash).clone()))
            .cloned()
            .collect()
    }
}
