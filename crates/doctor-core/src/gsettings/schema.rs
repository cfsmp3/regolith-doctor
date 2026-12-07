//! Schema files (`*.gschema.xml`) as `glib-compile-schemas` reads them.
//!
//! A file the compiler would reject is left out as a whole, as the
//! compiler does: markup it cannot read, an element or attribute it does
//! not know, a bad key name or type, a missing or invalid default, a
//! `<range>` or `<choices>` that does not fit the key, an enum used before
//! it is defined, a schema id or key name given twice, or an `<override>`
//! in a schema that extends no other. Enums are shared
//! by the files of one directory: the enum files (`*.enums.xml`, the same
//! markup) are read first, then the schema files, each in the byte order of
//! their names.

use std::collections::{BTreeMap, BTreeSet};

use crate::gvariant::{self, Type, Value};
use crate::markup::{self, Element, Node};

/// What kind of values a key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// A key with a `type`.
    Plain,
    /// An enum key: a string that is one of the enum's nicks.
    Enum,
    /// A flags key: an array of the flags' nicks.
    Flags,
}

/// One key of a schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// The key name.
    pub name: String,
    /// The type of its values (`s` for an enum key, `as` for a flags key).
    pub ty: Type,
    /// Plain, enum or flags.
    pub kind: KeyKind,
    /// The schema's default value.
    pub default: Value,
    /// The line of the `<default>` start tag.
    pub default_line: u32,
    /// `<range min max>`, as values of the key's type.
    pub range: Option<(Value, Value)>,
    /// The strings the key accepts: the `<choices>`, or the enum's or
    /// flags' nicks.
    pub choices: Option<Vec<String>>,
    /// `<aliases>`: (alias value, target).
    pub aliases: Vec<(String, String)>,
    /// Whether the default is marked for translation (`l10n`). Such a key
    /// takes no per-desktop override values.
    pub localized: bool,
}

impl Key {
    /// Whether every string in `value` is among the accepted strings (a
    /// key without choices accepts any).
    fn strings_valid(&self, value: &Value) -> bool {
        let Some(choices) = &self.choices else {
            return true;
        };
        strings(value)
            .iter()
            .all(|s| choices.iter().any(|c| c == s))
    }

    /// Whether `value` (of the key's type) is within the key's range.
    pub fn in_range(&self, value: &Value) -> bool {
        match &self.range {
            Some((min, max)) => {
                value.compare(min).is_some_and(|o| o.is_ge())
                    && value.compare(max).is_some_and(|o| o.is_le())
            }
            None => true,
        }
    }

    /// Checks a value as schema defaults and override files are checked:
    /// type, range, and choices or nicks (no aliases).
    pub fn check_strict(&self, value: &Value) -> Result<(), Rejection> {
        if value.type_string() != self.ty.as_str() {
            return Err(Rejection::Type);
        }
        if !self.in_range(value) {
            return Err(Rejection::Range);
        }
        if !self.strings_valid(value) {
            return Err(Rejection::Choices);
        }
        Ok(())
    }

    /// Checks a value read from a database, as GSettings does: the type
    /// must be the key's, the value within the range, and every string
    /// among the choices or nicks, where an alias stands for its target.
    /// Gives the value with aliases resolved.
    pub fn accept(&self, value: &Value) -> Result<Value, Rejection> {
        if value.type_string() != self.ty.as_str() {
            return Err(Rejection::Type);
        }
        if !self.in_range(value) {
            return Err(Rejection::Range);
        }
        if self.strings_valid(value) {
            return Ok(value.clone());
        }
        self.resolve_aliases(value).ok_or(Rejection::Choices)
    }

    fn resolve_aliases(&self, value: &Value) -> Option<Value> {
        let choices = self.choices.as_ref()?;
        let fix = |s: &str| -> Option<String> {
            if choices.iter().any(|c| c == s) {
                return Some(s.to_owned());
            }
            self.aliases
                .iter()
                .find(|(alias, _)| alias == s)
                .map(|(_, target)| target.clone())
        };
        match value {
            Value::String(s) => fix(s).map(Value::String),
            Value::Array(ty, items) => {
                let fixed = items
                    .iter()
                    .map(|item| fix(item.as_str()?).map(Value::String))
                    .collect::<Option<Vec<_>>>()?;
                Some(Value::Array(ty.clone(), fixed))
            }
            _ => None,
        }
    }
}

/// Why a value does not count for a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rejection {
    /// It is of another type.
    Type,
    /// It is outside the key's `<range>`.
    Range,
    /// A string is not among the choices or nicks.
    Choices,
}

impl Rejection {
    /// The word used in reports: `type`, `range` or `choices`.
    pub fn as_str(self) -> &'static str {
        match self {
            Rejection::Type => "type",
            Rejection::Range => "range",
            Rejection::Choices => "choices",
        }
    }
}

/// The strings of a string value or of an array of strings.
fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(_, items) => items.iter().filter_map(Value::as_str).collect(),
        Value::Maybe(_, Some(inner)) => strings(inner),
        _ => Vec::new(),
    }
}

/// One schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Schema {
    /// The schema id.
    pub id: String,
    /// Its fixed path; `None` for a relocatable schema.
    pub path: Option<String>,
    /// The schema file, as a path inside the root.
    pub file: String,
    /// The schema directory it comes from, as a path inside the root.
    pub dir: String,
    /// Its keys by name.
    pub keys: BTreeMap<String, Key>,
}

/// An enum or flags type.
#[derive(Debug, Clone)]
pub(crate) struct EnumDef {
    flags: bool,
    nicks: Vec<String>,
}

/// The enums known while a directory's files are read.
pub(crate) type Enums = BTreeMap<String, EnumDef>;

/// Reads one schema file. On success, gives its schemas and adds its
/// enums to `enums`; on failure, nothing is added.
pub(crate) fn parse_file(
    text: &str,
    file: &str,
    dir: &str,
    enums: &mut Enums,
    taken: &BTreeSet<String>,
) -> Result<Vec<Schema>, String> {
    let root = markup::parse(text).map_err(|e| e.to_string())?;
    if root.name != "schemalist" {
        return Err(format!(
            "element <{}> not allowed at the top level",
            root.name
        ));
    }
    allow_attributes(&root, &["gettext-domain"])?;
    no_text(&root)?;
    let list_domain = root.attribute("gettext-domain").is_some();
    let mut local_enums = enums.clone();
    let mut schemas = Vec::new();
    let mut ids = taken.clone();
    for element in root.elements() {
        match element.name.as_str() {
            "enum" | "flags" => {
                let (id, def) = parse_enum(element)?;
                if local_enums.contains_key(&id) {
                    return Err(format!("<enum id='{id}'> already specified"));
                }
                local_enums.insert(id, def);
            }
            "schema" => {
                let schema = parse_schema(element, file, dir, &local_enums, list_domain)?;
                if !ids.insert(schema.id.clone()) {
                    return Err(format!("<schema id='{}'> already specified", schema.id));
                }
                schemas.push(schema);
            }
            other => return Err(format!("element <{other}> not allowed inside <schemalist>")),
        }
    }
    *enums = local_enums;
    Ok(schemas)
}

fn allow_attributes(element: &Element, allowed: &[&str]) -> Result<(), String> {
    match element
        .attributes
        .iter()
        .find(|(name, _)| !allowed.contains(&name.as_str()))
    {
        Some((name, _)) => Err(format!(
            "attribute '{name}' invalid for element '{}'",
            element.name
        )),
        None => Ok(()),
    }
}

fn no_text(element: &Element) -> Result<(), String> {
    for node in &element.children {
        if let Node::Text(text) = node {
            if !text.trim().is_empty() {
                return Err(format!("text may not appear inside <{}>", element.name));
            }
        }
    }
    Ok(())
}

fn required<'e>(element: &'e Element, name: &str) -> Result<&'e str, String> {
    element
        .attribute(name)
        .ok_or_else(|| format!("element '{}' requires attribute '{name}'", element.name))
}

fn parse_enum(element: &Element) -> Result<(String, EnumDef), String> {
    allow_attributes(element, &["id"])?;
    no_text(element)?;
    let id = required(element, "id")?.to_owned();
    let flags = element.name == "flags";
    let mut nicks = Vec::new();
    for value in element.elements() {
        if value.name != "value" {
            return Err(format!(
                "element <{}> not allowed inside <{}>",
                value.name, element.name
            ));
        }
        allow_attributes(value, &["nick", "value"])?;
        no_text(value)?;
        let nick = required(value, "nick")?;
        let number = required(value, "value")?;
        if nick.chars().count() < 2 {
            return Err("nick must be a minimum of 2 characters".into());
        }
        let number =
            parse_c_integer(number).ok_or_else(|| format!("invalid numeric value '{number}'"))?;
        if i32::try_from(number).is_err() && u32::try_from(number).is_err() {
            return Err(format!("invalid numeric value '{number}'"));
        }
        if flags && (number as u32).count_ones() > 1 {
            return Err("flags values must have at most 1 bit set".into());
        }
        if nicks.iter().any(|n: &String| n == nick) {
            return Err(format!("<value nick='{nick}'/> already specified"));
        }
        nicks.push(nick.to_owned());
    }
    if nicks.is_empty() {
        return Err(format!(
            "<{}> must contain at least one <value>",
            element.name
        ));
    }
    Ok((id, EnumDef { flags, nicks }))
}

/// An integer as `strtoll` with base 0 reads it: decimal, `0x` hex or
/// leading-zero octal, with an optional sign; the whole text must be used.
fn parse_c_integer(text: &str) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, body) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits)
    };
    let value = i64::from_str_radix(body, radix).ok()?;
    Some(if negative { -value } else { value })
}

fn parse_schema(
    element: &Element,
    file: &str,
    dir: &str,
    enums: &Enums,
    list_domain: bool,
) -> Result<Schema, String> {
    allow_attributes(
        element,
        &["id", "path", "gettext-domain", "extends", "list-of"],
    )?;
    no_text(element)?;
    let id = required(element, "id")?.to_owned();
    let path = element.attribute("path").map(str::to_owned);
    if let Some(path) = &path {
        if !path.starts_with('/') || !path.ends_with('/') {
            return Err("a path, if given, must begin and end with a slash".into());
        }
    }
    let domain = list_domain || element.attribute("gettext-domain").is_some();
    let mut keys = BTreeMap::new();
    for child in element.elements() {
        match child.name.as_str() {
            "key" => {
                let key = parse_key(child, enums, domain)?;
                if keys.contains_key(&key.name) {
                    return Err(format!("<key name='{}'> already specified", key.name));
                }
                keys.insert(key.name.clone(), key);
            }
            "child" => {
                allow_attributes(child, &["name", "schema"])?;
                required(child, "name")?;
                required(child, "schema")?;
            }
            "override" => {
                allow_attributes(child, &["name", "l10n", "context"])?;
                if element.attribute("extends").is_none() {
                    return Err(
                        "<override> given but schema isn\u{2019}t extending anything".into(),
                    );
                }
            }
            other => return Err(format!("element <{other}> not allowed inside <schema>")),
        }
    }
    Ok(Schema {
        id,
        path,
        file: file.to_owned(),
        dir: dir.to_owned(),
        keys,
    })
}

/// Checks a key name: a lowercase letter first, then lowercase letters,
/// digits and single dashes, not ending in a dash, at most 1024 bytes.
fn check_key_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    if bytes.first().is_none_or(|b| !b.is_ascii_lowercase()) {
        return Err(format!(
            "invalid name '{name}': names must begin with a lowercase letter"
        ));
    }
    if name.contains("--") {
        return Err(format!(
            "invalid name '{name}': two successive hyphens are not permitted"
        ));
    }
    if name.ends_with('-') {
        return Err(format!(
            "invalid name '{name}': the last character may not be a hyphen"
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(format!("invalid name '{name}': invalid character"));
    }
    if name.len() > 1024 {
        return Err(format!("invalid name '{name}': maximum length is 1024"));
    }
    Ok(())
}

/// The smallest and largest value of a numeric type.
fn type_limits(ty: &Type) -> Option<(Value, Value)> {
    Some(match ty.as_str() {
        "y" => (Value::Byte(0), Value::Byte(u8::MAX)),
        "n" => (Value::Int16(i16::MIN), Value::Int16(i16::MAX)),
        "q" => (Value::Uint16(0), Value::Uint16(u16::MAX)),
        "i" => (Value::Int32(i32::MIN), Value::Int32(i32::MAX)),
        "u" => (Value::Uint32(0), Value::Uint32(u32::MAX)),
        "x" => (Value::Int64(i64::MIN), Value::Int64(i64::MAX)),
        "t" => (Value::Uint64(0), Value::Uint64(u64::MAX)),
        "d" => (Value::Double(f64::MIN), Value::Double(f64::MAX)),
        _ => return None,
    })
}

fn parse_key(element: &Element, enums: &Enums, domain: bool) -> Result<Key, String> {
    allow_attributes(element, &["name", "type", "enum", "flags"])?;
    no_text(element)?;
    let name = required(element, "name")?.to_owned();
    check_key_name(&name)?;
    let given: Vec<&str> = ["type", "enum", "flags"]
        .into_iter()
        .filter(|a| element.attribute(a).is_some())
        .collect();
    if given.len() != 1 {
        return Err(
            "exactly one of 'type', 'enum' or 'flags' must be specified as an attribute to <key>"
                .into(),
        );
    }
    let (ty, kind, mut choices) = match given[0] {
        "type" => {
            let text = element.attribute("type").unwrap_or_default();
            let ty = Type::parse(text)
                .filter(Type::is_definite)
                .ok_or_else(|| format!("invalid GVariant type string '{text}'"))?;
            (ty, KeyKind::Plain, None)
        }
        attr => {
            let id = element.attribute(attr).unwrap_or_default();
            let flags = attr == "flags";
            let def = enums
                .get(id)
                .filter(|d| d.flags == flags)
                .ok_or_else(|| format!("<{attr} id='{id}'> not (yet) defined"))?;
            let ty = Type::of(if flags { "as" } else { "s" });
            let kind = if flags { KeyKind::Flags } else { KeyKind::Enum };
            (ty, kind, Some(def.nicks.clone()))
        }
    };
    let mut default: Option<(String, u32)> = None;
    let mut range = None;
    let mut aliases = Vec::new();
    let mut has_choices = false;
    let mut localized = false;
    for child in element.elements() {
        match child.name.as_str() {
            "summary" | "description" => allow_attributes(child, &[])?,
            "default" => {
                allow_attributes(child, &["l10n", "context"])?;
                if child.attribute("l10n").is_some() && !domain {
                    return Err("l10n requested, but no gettext domain given".into());
                }
                // As in the compiler, a later default replaces an earlier
                // one, and a default marked for translation keeps the key
                // marked.
                default = Some((child.text(), child.line));
                localized |= child.attribute("l10n").is_some();
            }
            "range" => {
                allow_attributes(child, &["min", "max"])?;
                no_text(child)?;
                let (lo, hi) = type_limits(&ty)
                    .filter(|_| kind == KeyKind::Plain)
                    .ok_or_else(|| format!("<range> not allowed for keys of type '{ty}'"))?;
                let bound = |attr: &str, fallback: Value| -> Result<Value, String> {
                    match child.attribute(attr) {
                        Some(text) => gvariant::parse(text, &ty).map_err(|e| e.to_string()),
                        None => Ok(fallback),
                    }
                };
                let (min, max) = (bound("min", lo)?, bound("max", hi)?);
                if min.compare(&max).is_some_and(|o| o.is_gt()) {
                    return Err("<range> specified minimum is greater than maximum".into());
                }
                range = Some((min, max));
            }
            "choices" => {
                allow_attributes(child, &[])?;
                no_text(child)?;
                if kind != KeyKind::Plain || !matches!(ty.as_str(), "s" | "as" | "ms") {
                    return Err(format!("<choices> not allowed for keys of type '{ty}'"));
                }
                let mut list: Vec<String> = Vec::new();
                for choice in child.elements() {
                    if choice.name != "choice" {
                        return Err(format!(
                            "element <{}> not allowed inside <choices>",
                            choice.name
                        ));
                    }
                    allow_attributes(choice, &["value"])?;
                    no_text(choice)?;
                    let value = required(choice, "value")?;
                    if list.iter().any(|c| c == value) {
                        return Err(format!("<choice value='{value}'/> already given"));
                    }
                    list.push(value.to_owned());
                }
                if list.is_empty() {
                    return Err("<choices> must contain at least one <choice>".into());
                }
                choices = Some(list);
                has_choices = true;
            }
            "aliases" => {
                allow_attributes(child, &[])?;
                no_text(child)?;
                let Some(valid) = choices
                    .as_ref()
                    .filter(|_| kind != KeyKind::Plain || has_choices)
                else {
                    return Err("<aliases> can only be specified for keys with enumerated or flags types or after <choices>".into());
                };
                for alias in child.elements() {
                    if alias.name != "alias" {
                        return Err(format!(
                            "element <{}> not allowed inside <aliases>",
                            alias.name
                        ));
                    }
                    allow_attributes(alias, &["value", "target"])?;
                    no_text(alias)?;
                    let value = required(alias, "value")?;
                    let target = required(alias, "target")?;
                    if valid.iter().any(|c| c == value) {
                        return Err(format!(
                            "<alias value='{value}'/> given when it is already a valid value"
                        ));
                    }
                    if !valid.iter().any(|c| c == target) {
                        return Err(format!("<alias target='{target}'/> is not a valid value"));
                    }
                    if aliases.iter().any(|(v, _): &(String, String)| v == value) {
                        return Err(format!("<alias value='{value}'/> already specified"));
                    }
                    aliases.push((value.to_owned(), target.to_owned()));
                }
            }
            other => return Err(format!("element <{other}> not allowed inside <key>")),
        }
    }
    let Some((text, default_line)) = default else {
        return Err("element <default> is required in <key>".into());
    };
    let default = gvariant::parse(&text, &ty)
        .map_err(|e| format!("failed to parse <default> value of type '{ty}': {e}"))?;
    let key = Key {
        name,
        ty,
        kind,
        default,
        default_line,
        range,
        choices,
        aliases,
        localized,
    };
    match key.check_strict(&key.default) {
        Ok(()) => Ok(key),
        Err(Rejection::Range) => Err("<default> is not contained in the specified range".into()),
        Err(_) => Err("<default> contains a string not in <choices>".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(xml: &str) -> Result<Vec<Schema>, String> {
        parse_file(
            xml,
            "/f.gschema.xml",
            "/d",
            &mut Enums::new(),
            &BTreeSet::new(),
        )
    }

    #[test]
    fn reads_keys_enums_ranges_and_lines() {
        let xml = "<schemalist gettext-domain='x'>\n<enum id='e'><value nick='one' value='1'/><value nick='two' value='0x2'/></enum>\n<schema id='t' path='/t/'>\n<key name='k' enum='e'>\n  <default>'two'</default>\n  <aliases><alias value='deux' target='two'/></aliases>\n</key>\n<key name='r' type='d'><range min='0.5' max='3'/><default l10n='messages'>1</default></key>\n</schema>\n<schema id='t.reloc'><key name='s' type='s'><default>'x'</default></key></schema>\n</schemalist>\n";
        let schemas = one(xml).unwrap();
        let k = &schemas[0].keys["k"];
        assert_eq!(k.kind, KeyKind::Enum);
        assert_eq!(k.default_line, 5);
        assert_eq!(
            k.accept(&Value::String("deux".into())),
            Ok(Value::String("two".into()))
        );
        assert_eq!(
            k.check_strict(&Value::String("deux".into())),
            Err(Rejection::Choices)
        );
        let r = &schemas[0].keys["r"];
        assert_eq!(r.default, Value::Double(1.0));
        assert_eq!(r.accept(&Value::Double(5.0)), Err(Rejection::Range));
        assert_eq!(r.accept(&Value::Int32(1)), Err(Rejection::Type));
        assert_eq!(schemas[1].path, None);
    }

    #[test]
    fn files_are_judged_as_glib_compile_schemas_judges_them() {
        // Each case as glib-compile-schemas 2.88 has it.
        // Two defaults: the file is compiled, the last default counts.
        let schemas = one("<schemalist><schema id='t' path='/t/'><key name='k' type='i'>\n<default>1</default>\n<default>2</default>\n</key></schema></schemalist>").unwrap();
        assert_eq!(schemas[0].keys["k"].default, Value::Int32(2));
        assert_eq!(schemas[0].keys["k"].default_line, 3);
        // A path with two slashes in a row is compiled, and works.
        let schemas = one("<schemalist><schema id='t' path='/org//t/'><key name='k' type='i'><default>1</default></key></schema></schemalist>").unwrap();
        assert_eq!(schemas[0].path.as_deref(), Some("/org//t/"));
        // An override in a schema that extends nothing makes the compiler
        // ignore the whole file.
        assert_eq!(
            one(
                "<schemalist><schema id='t' path='/t/'><key name='k' type='i'><default>1</default></key><override name='k'>2</override></schema></schemalist>"
            ),
            Err("<override> given but schema isn\u{2019}t extending anything".to_owned())
        );
        // In a schema that extends another, it is read as before.
        let schemas = one("<schemalist><schema id='b'><key name='k' type='i'><default>1</default></key></schema><schema id='t' path='/t/' extends='b'><override name='k'>2</override></schema></schemalist>").unwrap();
        assert_eq!(schemas.len(), 2);
    }

    #[test]
    fn files_the_compiler_rejects_are_rejected() {
        let s = |body: &str| {
            format!("<schemalist><schema id='t' path='/t/'>{body}</schema></schemalist>")
        };
        for bad in [
            s("<key name='k' type='s'><default>'v'</default><foo/></key>"),
            s("<key name='k' type='s' bogus='1'><default>'v'</default></key>"),
            s("<key name='K' type='s'><default>'v'</default></key>"),
            s("<key name='a--b' type='s'><default>'v'</default></key>"),
            s("<key name='k' type='i'><default>'v'</default></key>"),
            s("<key name='k' type='i'><range min='1' max='3'/><default>5</default></key>"),
            s("<key name='k' type='s'><choices><choice value='a'/></choices><default>'b'</default></key>"),
            s("<key name='k' type='s'></key>"),
            s("<key name='k' enum='nope'><default>'v'</default></key>"),
            s("<key name='k' type='s'><range min='1' max='3'/><default>'v'</default></key>"),
            s("<key name='k' type='s'><default>'v'</default></key><key name='k' type='s'><default>'w'</default></key>"),
            s("<key name='k' type='s'><default l10n='messages'>'v'</default></key>"),
            "<schemalist><schema id='t' path='/t'><key name='k' type='s'><default>'v'</default></key></schema></schemalist>".into(),
            "<schemalist><flags id='f'><value nick='fa' value='3'/></flags></schemalist>".into(),
            "<schemalist><enum id='e'><value nick='a' value='1'/></enum></schemalist>".into(),
        ] {
            assert!(one(&bad).is_err(), "{bad}");
        }
    }

    /// A schema list holding one schema with `body`.
    fn schema(body: &str) -> String {
        format!("<schemalist><schema id='t' path='/t/'>{body}</schema></schemalist>")
    }

    /// A schema holding one key `k` of type `s`, unless `attrs` says
    /// otherwise, with `inner` inside it.
    fn key(attrs: &str, inner: &str) -> String {
        schema(&format!("<key {attrs}>{inner}</key>"))
    }

    #[test]
    fn each_rejection_says_why() {
        // glib-compile-schemas --strict rejects each of these files too.
        let long = format!("name='{}' type='s'", "k".repeat(1025));
        let s = "name='k' type='s'";
        for (xml, why) in [
            ("<schema id='t'/>".to_owned(), "element <schema> not allowed at the top level".to_owned()),
            ("<schemalist><enum id='e'><value nick='aa' value='1'/></enum><enum id='e'><value nick='bb' value='1'/></enum></schemalist>".into(), "<enum id='e'> already specified".into()),
            ("<schemalist><schema id='t'/><schema id='t'/></schemalist>".into(), "<schema id='t'> already specified".into()),
            ("<schemalist><bogus/></schemalist>".into(), "element <bogus> not allowed inside <schemalist>".into()),
            ("<schemalist>text</schemalist>".into(), "text may not appear inside <schemalist>".into()),
            ("<schemalist><enum><value nick='aa' value='1'/></enum></schemalist>".into(), "element 'enum' requires attribute 'id'".into()),
            ("<schemalist><enum id='e'><bogus/></enum></schemalist>".into(), "element <bogus> not allowed inside <enum>".into()),
            ("<schemalist><enum id='e'><value nick='aa' value='zz'/></enum></schemalist>".into(), "invalid numeric value 'zz'".into()),
            ("<schemalist><enum id='e'><value nick='aa' value='0x1ffffffff'/></enum></schemalist>".into(), "invalid numeric value '8589934591'".into()),
            ("<schemalist><enum id='e'><value nick='aa' value='1'/><value nick='aa' value='2'/></enum></schemalist>".into(), "<value nick='aa'/> already specified".into()),
            ("<schemalist><enum id='e'></enum></schemalist>".into(), "<enum> must contain at least one <value>".into()),
            (schema("<child name='c'/>"), "element 'child' requires attribute 'schema'".into()),
            (schema("<bogus/>"), "element <bogus> not allowed inside <schema>".into()),
            (key("name='k-' type='s'", "<default>'v'</default>"), "invalid name 'k-': the last character may not be a hyphen".into()),
            (key("name='k_x' type='s'", "<default>'v'</default>"), "invalid name 'k_x': invalid character".into()),
            (key(&long, "<default>'v'</default>"), format!("invalid name '{}': maximum length is 1024", "k".repeat(1025))),
            (key("name='k' type='s' enum='e'", "<default>'v'</default>"), "exactly one of 'type', 'enum' or 'flags' must be specified as an attribute to <key>".into()),
            (key("name='k' type='zz'", "<default>'v'</default>"), "invalid GVariant type string 'zz'".into()),
            (key("name='k' type='i'", "<range min='zz'/><default>2</default>"), "unknown keyword".into()),
            (key("name='k' type='i'", "<range min='9' max='1'/><default>2</default>"), "<range> specified minimum is greater than maximum".into()),
            (key("name='k' type='i'", "<choices><choice value='a'/></choices><default>1</default>"), "<choices> not allowed for keys of type 'i'".into()),
            (key(s, "<choices><bogus/></choices><default>'a'</default>"), "element <bogus> not allowed inside <choices>".into()),
            (key(s, "<choices><choice value='a'/><choice value='a'/></choices><default>'a'</default>"), "<choice value='a'/> already given".into()),
            (key(s, "<choices></choices><default>'a'</default>"), "<choices> must contain at least one <choice>".into()),
            (key(s, "<aliases><alias value='x' target='a'/></aliases><default>'a'</default>"), "<aliases> can only be specified for keys with enumerated or flags types or after <choices>".into()),
            (key(s, "<choices><choice value='a'/></choices><aliases><bogus/></aliases><default>'a'</default>"), "element <bogus> not allowed inside <aliases>".into()),
            (key(s, "<choices><choice value='a'/></choices><aliases><alias value='a' target='a'/></aliases><default>'a'</default>"), "<alias value='a'/> given when it is already a valid value".into()),
            (key(s, "<choices><choice value='a'/></choices><aliases><alias value='x' target='z'/></aliases><default>'a'</default>"), "<alias target='z'/> is not a valid value".into()),
            (key(s, "<choices><choice value='a'/></choices><aliases><alias value='x' target='a'/><alias value='x' target='a'/></aliases><default>'a'</default>"), "<alias value='x'/> already specified".into()),
            (key(s, "<default>'v</default>"), "failed to parse <default> value of type 's': unterminated string constant".into()),
            (key(s, "<bogus/><default>'v'</default>"), "element <bogus> not allowed inside <key>".into()),
        ] {
            assert_eq!(one(&xml), Err(why), "{xml}");
        }
        assert!(one("<schemalist><schema").is_err());
    }

    #[test]
    fn files_the_compiler_accepts_are_read() {
        // glib-compile-schemas --strict accepts each of these files too.
        let enum_key = |value: &str| {
            format!(
                "<schemalist><enum id='e'><value nick='aa' value='{value}'/></enum><schema id='t' path='/t/'><key name='k' enum='e'><default>'aa'</default></key></schema></schemalist>"
            )
        };
        for value in ["-1", "010", "+3"] {
            assert_eq!(
                one(&enum_key(value)).unwrap()[0].keys["k"].choices,
                Some(vec!["aa".to_owned()])
            );
        }
        let read = |xml: String| one(&xml).unwrap().remove(0);
        let t = read(schema(
            "<child name='c' schema='t.c'/><key name='k' type='s'><summary>S</summary><description>D</description><default>'v'</default></key>",
        ));
        assert_eq!(t.keys["k"].default, Value::String("v".into()));
        for (ty, range, min, max) in [
            (
                "y",
                "<range min='1'/>",
                Value::Byte(1),
                Value::Byte(u8::MAX),
            ),
            (
                "n",
                "<range max='5'/>",
                Value::Int16(i16::MIN),
                Value::Int16(5),
            ),
            ("q", "<range/>", Value::Uint16(0), Value::Uint16(u16::MAX)),
            (
                "u",
                "<range min='1' max='9'/>",
                Value::Uint32(1),
                Value::Uint32(9),
            ),
            (
                "x",
                "<range min='1' max='9'/>",
                Value::Int64(1),
                Value::Int64(9),
            ),
            (
                "t",
                "<range min='1' max='9'/>",
                Value::Uint64(1),
                Value::Uint64(9),
            ),
        ] {
            let t = read(key(
                &format!("name='k' type='{ty}'"),
                &format!("{range}<default>2</default>"),
            ));
            assert_eq!(t.keys["k"].range, Some((min, max)), "{ty}");
        }
        let t = read(key(
            "name='k' type='as'",
            "<choices><choice value='a'/><choice value='b'/></choices><default>['a']</default>",
        ));
        let k = &t.keys["k"];
        assert_eq!(
            k.check_strict(&gvariant::parse("['b', 'c']", &k.ty).unwrap()),
            Err(Rejection::Choices)
        );
        let t = read(key(
            "name='k' type='ms'",
            "<choices><choice value='a'/></choices><aliases><alias value='x' target='a'/></aliases><default>just 'a'</default>",
        ));
        let k = &t.keys["k"];
        assert_eq!(
            k.check_strict(&gvariant::parse("just 'b'", &k.ty).unwrap()),
            Err(Rejection::Choices)
        );
        assert_eq!(
            k.check_strict(&gvariant::parse("nothing", &k.ty).unwrap()),
            Ok(())
        );
        // An alias stands for its target in a string, not in a maybe.
        assert_eq!(
            k.accept(&gvariant::parse("just 'x'", &k.ty).unwrap()),
            Err(Rejection::Choices)
        );
    }

    #[test]
    fn aliases_resolve_inside_arrays_and_rejections_have_words() {
        let xml = "<schemalist><flags id='f'><value nick='aa' value='1'/><value nick='bb' value='2'/></flags><schema id='t' path='/t/'><key name='k' flags='f'><default>['aa']</default><aliases><alias value='cc' target='bb'/></aliases></key></schema></schemalist>";
        let k = &one(xml).unwrap()[0].keys["k"];
        let flags = |text: &str| gvariant::parse(text, &Type::of("as")).unwrap();
        assert_eq!(k.accept(&flags("['aa', 'cc']")), Ok(flags("['aa', 'bb']")));
        assert_eq!(k.accept(&flags("['zz']")), Err(Rejection::Choices));
        assert_eq!(
            k.check_strict(&Value::String("aa".into())),
            Err(Rejection::Type)
        );
        let words: Vec<&str> = [Rejection::Type, Rejection::Range, Rejection::Choices]
            .into_iter()
            .map(Rejection::as_str)
            .collect();
        assert_eq!(words, ["type", "range", "choices"]);
    }
}
