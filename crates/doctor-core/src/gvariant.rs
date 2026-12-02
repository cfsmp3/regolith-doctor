//! GVariant, the value system of GSettings and dconf: types, values, the
//! text format (`g_variant_parse` and the printer `gsettings get` uses)
//! and the serialised form dconf databases hold.
//!
//! - [`Type`]: a complete type string.
//! - [`Value`]: a value, with [`Value::print`] giving the text
//!   `gsettings get` shows.
//! - [`parse`]: the text format, always with the type the value must have.
//! - [`from_bytes`] and [`from_variant_bytes`]: the serialised form.

mod serial;
mod text;
mod ty;
mod value;

pub use serial::{default_of, from_bytes, from_variant_bytes};
pub use text::{ParseError, is_object_path, is_signature, parse, parse_untyped};
pub use ty::{MAX_DEPTH, Type};
pub use value::{Value, print_double};
