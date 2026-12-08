use crate::util::registry::export_models;

pub mod deploy;
pub mod error;
pub mod eval;
pub mod limits;
pub mod metadata;
pub mod observability;
pub mod redex;

// NOTE: maybe remove these?
pub use deploy::*;
pub use eval::*;
pub use limits::*;
pub use metadata::*;
pub use observability::*;
pub use redex::*;

export_models!(
    use deploy,
    use error,
    use eval,
    use limits,
    use metadata,
    use observability,
    use redex
);
