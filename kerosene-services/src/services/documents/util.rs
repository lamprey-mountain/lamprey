use std::time::Duration;

use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::error::{ApiError, ErrorCode};
use tracing::trace;
use yrs::updates::decoder::Decode;
use yrs::{Doc, GetString, Out, ReadTxn, StateVector, Text, Transact, Update};

use crate::prelude::*;
use crate::services::documents::serialized::{FromDoc, SerializedProse};

/// name of the single yrs root shared type inside every document
pub const DOCUMENT_ROOT_NAME: &str = "doc";

/// maximum allowed UTF-8 byte length for `DocumentKind::Plain` documents (256 KiB)
pub const MAX_PLAIN_DOCUMENT_BYTES: usize = 256 * 1024;

/// interval for batching live edits into automatic immutable `Change` snapshots
pub const AUTO_FLUSH_INTERVAL: Duration = Duration::from_secs(15);

/// idle timeout before unloading an inactive document actor with no presence
pub const IDLE_UNLOAD_INTERVAL: Duration = Duration::from_secs(60);

/// encode an empty yrs snapshot for the given document kind
pub fn empty_doc_snapshot(kind: DocumentKind) -> Vec<u8> {
    let doc = Doc::new();
    match kind {
        DocumentKind::Prose => {
            doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
        }
        DocumentKind::Plain => {
            doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
        }
    }
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
}

/// encode a yrs `Plain` document snapshot seeded with UTF-8 text
pub fn plain_doc_snapshot(content: &str) -> Vec<u8> {
    let doc = Doc::new();
    let text = doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
    if !content.is_empty() {
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 0, content);
    }
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
}

/// decode a persisted yrs snapshot into high-level `DocumentContent`
pub fn content_from_snapshot(kind: DocumentKind, bytes: &[u8]) -> Result<DocumentContent> {
    let doc = Doc::new();
    match kind {
        DocumentKind::Prose => {
            doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
        }
        DocumentKind::Plain => {
            doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
        }
    }

    if !bytes.is_empty() {
        let update = Update::decode_v1(bytes)?;
        let mut txn = doc.transact_mut();
        txn.apply_update(update)?;
    }

    Ok(content_from_doc(kind, &doc))
}

/// extract `DocumentContent` from a live `yrs::Doc`
pub fn content_from_doc(kind: DocumentKind, doc: &Doc) -> DocumentContent {
    match kind {
        DocumentKind::Prose => {
            let prose = SerializedProse::from_doc_lenient(doc);
            DocumentContent::Prose {
                components: prose.components,
            }
        }
        DocumentKind::Plain => {
            let root = doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
            let txn = doc.transact();
            DocumentContent::Plain {
                content: root.get_string(&txn),
            }
        }
    }
}

/// classify uploaded bytes as an editable `Plain` document when `<= 256 KiB`,
/// valid UTF-8, and containing no NUL bytes
pub fn classify_plain_text(bytes: &[u8]) -> Option<&str> {
    if bytes.len() > MAX_PLAIN_DOCUMENT_BYTES {
        return None;
    }
    if bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

/// validate a single file or directory path segment name
pub fn validate_file_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 256 {
        return Err(Error::ApiError(ApiError::with_message(
            ErrorCode::InvalidData,
            "file name must be between 1 and 256 bytes".to_string(),
        )));
    }
    if name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(Error::ApiError(ApiError::with_message(
            ErrorCode::InvalidData,
            "file name must be a single path segment without '/', NUL, '.', or '..'".to_string(),
        )));
    }
    Ok(())
}

/// compute character count of a yrs update item for diff statistics
pub fn get_update_len(v: &Out, txn: &yrs::TransactionMut) -> usize {
    match v {
        Out::Any(yrs::Any::String(s)) => {
            let len = s.chars().count();
            trace!(len = len, "get_update_len matched Any::String");
            len
        }
        Out::YText(t) => {
            let len = t.get_string(txn).chars().count();
            trace!(len = len, "get_update_len matched YText");
            len
        }
        Out::YXmlText(t) => {
            let len = t.get_string(txn).chars().count();
            trace!(len = len, "get_update_len matched YXmlText");
            len
        }
        Out::YXmlElement(e) => {
            let len = e.get_string(txn).chars().count();
            trace!(len = len, "get_update_len matched YXmlElement");
            len
        }
        _ => {
            trace!("get_update_len matched other");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_plain_text_accepts_valid_utf8_within_limit() {
        assert_eq!(classify_plain_text(b""), Some(""));
        assert_eq!(
            classify_plain_text(b"console.log('hi');\n"),
            Some("console.log('hi');\n")
        );

        let exact = vec![b'a'; MAX_PLAIN_DOCUMENT_BYTES];
        assert!(classify_plain_text(&exact).is_some());
    }

    #[test]
    fn classify_plain_text_rejects_oversized_nul_and_invalid_utf8() {
        let too_big = vec![b'a'; MAX_PLAIN_DOCUMENT_BYTES + 1];
        assert_eq!(classify_plain_text(&too_big), None);

        assert_eq!(classify_plain_text(b"hello\0world"), None);
        assert_eq!(classify_plain_text(&[0xff, 0xfe, 0xfd]), None);
    }

    #[test]
    fn validate_file_name_checks_segments() {
        assert!(validate_file_name("index.js").is_ok());
        assert!(validate_file_name(".env").is_ok());
        assert!(validate_file_name("").is_err());
        assert!(validate_file_name(".").is_err());
        assert!(validate_file_name("..").is_err());
        assert!(validate_file_name("a/b.js").is_err());
        assert!(validate_file_name("a\0b").is_err());
    }

    #[test]
    fn plain_snapshot_roundtrip() {
        let snap = plain_doc_snapshot("export default 42;");
        let content = content_from_snapshot(DocumentKind::Plain, &snap).unwrap();
        assert!(matches!(
            content,
            DocumentContent::Plain { content } if content == "export default 42;"
        ));
    }
}
