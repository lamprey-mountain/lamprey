use std::collections::HashSet;

use common::v1::types::error::{ApiError, ErrorCode};
use common::v2::types::MediaId;
use common::v2::types::media::MediaReference;
use serde::Serialize;

use crate::{Error, Result};

/// Reject message input containing NUL characters before validation or processing.
pub fn reject_nul<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    let value = serde_json::to_value(value)?;
    if contains_nul(&value) {
        return Err(ApiError::with_message(
            ErrorCode::MessageContainsNul,
            "NUL characters are not allowed in messages".to_string(),
        )
        .into());
    }
    Ok(())
}

fn contains_nul(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(s) => s.contains('\0'),
        serde_json::Value::Array(items) => items.iter().any(contains_nul),
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        _ => false,
    }
}

#[derive(Default)]
pub struct MediaRegistry {
    pub known: HashSet<MediaId>,
    pub duplicates: HashSet<MediaId>,
}

impl MediaRegistry {
    pub fn insert(&mut self, media_id: MediaId) {
        if !self.known.insert(media_id) {
            self.duplicates.insert(media_id);
        }
    }

    pub fn insert_ref(&mut self, mr: &MediaReference) -> Result<()> {
        let Some(media_id) = mr.media_id() else {
            return Err(Error::Unimplemented);
        };

        self.insert(media_id);
        Ok(())
    }

    // PERF: this could probably be improved
    pub fn extend(&mut self, ids: &[MediaId]) {
        for id in ids {
            self.insert(*id);
        }
    }

    pub fn extend_refs(&mut self, items: &[MediaReference]) {
        for i in items {
            let _ = self.insert_ref(i);
        }
    }

    pub fn check(&self) -> Result<()> {
        if self.duplicates.is_empty() {
            Ok(())
        } else {
            let dupes: Vec<_> = self.duplicates.iter().map(|m| m.to_string()).collect();
            Err(Error::ApiError(ApiError::with_message(
                ErrorCode::DuplicateMediaId,
                format!(
                    "You've used some media ids multiple times, but media can only be used once. Media ids: {}",
                    dupes.join(", ")
                ),
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rejects_nul_in_values_and_keys() {
        let err = reject_nul(&json!("hello\0world")).unwrap_err();
        assert!(matches!(
            err,
            Error::ApiError(ApiError { code: ErrorCode::MessageContainsNul, .. })
        ));
        assert!(reject_nul(&json!({"a\0b": "ok"})).is_err());
        assert!(reject_nul(&json!({"nested": [{"value": "a\0b"}]})).is_err());
    }

    #[test]
    fn allows_input_without_nul() {
        reject_nul(&json!({"message": "hello", "nested": [1, true, null]})).unwrap();
    }
}
