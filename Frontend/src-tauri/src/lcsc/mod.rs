//! Local Allegro footprint build helpers.
//!
//! The online LCSC (立创商城) fetch / parse / generate pipeline was removed in this
//! local-only edition. What stays is the pure-local `allegro_builder` batch runner and
//! its IR / fixer types, which Footprint Hub, iBOM, Quick Export and the installer
//! depend on for headless Allegro script execution.

pub mod allegro_builder;
pub mod fixer;
pub mod ir;
