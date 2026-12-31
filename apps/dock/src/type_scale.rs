//! The type ladder, re-exported from `muelle_ui`.
//!
//! It moved to `crates/muelle-ui` when the file window's quick-look panel
//! needed the same rungs: two copies of "what size is a caption" is how the
//! shell ended up with twenty-one sizes in the first place. The call sites in
//! this binary still say `crate::type_scale::LABEL`, so this module stays as
//! the name they use; the numbers themselves have one home.

pub use muelle_ui::type_scale::*;
