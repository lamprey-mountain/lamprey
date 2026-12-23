pub mod body;
pub mod context;
pub mod member_list;
pub mod random;
pub mod registry;
pub mod routes;

// PERF: use a streamable body?
// TODO: move to mod body?
/// wrapper for body bytes
#[derive(Clone)]
pub struct FederationBody(pub ::bytes::Bytes);

pub use lamprey_macros::Diff;

pub trait Diff {
    type Target;

    /// whether this patch would change the other resource
    fn changes(&self, other: &Self::Target) -> bool;

    /// apply the patch to the target, returning the modified value
    fn apply(self, other: Self::Target) -> Self::Target;
}

pub fn is_valid_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > 253 {
        return false;
    }

    // Optional trailing dot
    let s = s.strip_suffix('.').unwrap_or(s);

    if s.is_empty() {
        return false;
    }

    for label in s.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }

        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }

        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return false;
        }
    }

    true
}

/// Replace NUL characters, which cannot be stored in PostgreSQL text or jsonb columns.
pub fn replace_nul(s: &str) -> String {
    if s.contains('\0') {
        s.replace('\0', "\u{FFFD}")
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_nul_replaces_nul_characters() {
        assert_eq!(replace_nul("a\0b\0"), "a\u{FFFD}b\u{FFFD}");
        assert_eq!(replace_nul("hello"), "hello");
    }
}
