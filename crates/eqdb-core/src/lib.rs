//! Shared guts of eqdb: the contribution format, the site database, and the
//! handful of formatters both the web pages and the command-line tools need.
//!
//! The domain model deliberately lives elsewhere. Recipes, creature profiles,
//! zone modes and the game tag are `norrlog-core` types, used here directly
//! rather than restated, so there is exactly one definition of what a recipe
//! is and no way for the parser and the site to drift apart.

pub mod aa;
pub mod bundle;
pub mod calendar;
pub mod fmt;
pub mod items;
pub mod quests;
pub mod slug;
pub mod spells;
pub mod store;

pub use aa::{aa_key, Agreement, RankRow};
pub use bundle::{Bundle, DropRow, KillRow, LogSource, VendorRow, BUNDLE_VERSION};
pub use slug::slug;
pub use store::{recipe_id, Store};
