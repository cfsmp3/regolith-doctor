//! What a Regolith session's look loader would write into GNOME's
//! settings, worked out from the files alone.
//!
//! Only the default loader (`/usr/share/regolith-look/default_loader.sh`,
//! which every shipped look names in `regolith.look.loader`) is modelled.
//! It reads each resource with the session's getter and runs one
//! `gsettings set` per non-empty value:
//!
//! - **Getters.** The i3 session asks the resource manager for its best
//!   match, decoded as Xlib decodes it ([`xrm::xlib_value`]); the sway
//!   session reads the stored text of exactly that key, and nothing when
//!   it is empty.
//! - **Interface steps**, in order: `gtk.theme_name`,
//!   `gtk.icon_theme_name`, `gtk.font_name`, `gtk.document_font_name` and
//!   `gtk.monospace_font_name` set `gtk-theme`, `icon-theme`,
//!   `font-name`, `document-font-name` and `monospace-font-name` of
//!   `org.gnome.desktop.interface`; `gtk.color_scheme` sets
//!   `color-scheme` where the schema has that key.
//! - **The background.** `regolith.wallpaper.file`, a leading `~` replaced
//!   by the home's text, resolved inside the root with links followed: a
//!   regular file sets `picture-uri` (and `picture-uri-dark` where the key
//!   exists) to its `file://` URI and `picture-options` to
//!   `regolith.wallpaper.options` or `wallpaper`. A non-empty file that is
//!   no regular file sets nothing. Without a file, a primary colour sets
//!   `picture-options none`, `picture-uri none` and `primary-color`, then
//!   `secondary-color` and `color-shading-type` when both have a value,
//!   else `color-shading-type solid`.
//! - **What `gsettings set` stores** ([`gsettings_value`]): the text parsed
//!   as GVariant text of the key's type; for a string key, text that does
//!   not parse and does not start with a quote is stored as it is. The
//!   value must then pass the key's range and choices or enum nicks. A
//!   refused value, or a key the schemas lack, ends the loader (it runs
//!   with `set -e`): that write and every later one are not made. Only a
//!   missing `color-scheme` or `picture-uri-dark` is skipped instead, as
//!   the loader asks `gsettings list-keys` first.
//!
//! Nothing here starts a program: the getters, the loader and `gsettings`
//! are modelled, not run.

use crate::finding::Session;
use crate::gsettings::{Key, Settings};
use crate::gvariant::{self, Value};
use crate::rootfs::{FileKind, RootFs};
use crate::xres::db::Definition;
use crate::xres::session::{HomeFiles, Resolved};
use crate::xres::xrm;

/// The loader the prediction models.
pub const DEFAULT_LOADER: &str = "/usr/share/regolith-look/default_loader.sh";
/// The resource naming a session's loader.
pub const LOADER_KEY: &str = "regolith.look.loader";
/// The schema of the interface steps.
pub const INTERFACE: &str = "org.gnome.desktop.interface";
/// The schema of the background step.
pub const BACKGROUND: &str = "org.gnome.desktop.background";
/// The resource naming the wallpaper picture.
pub const WALLPAPER_FILE: &str = "regolith.wallpaper.file";
/// The resource giving the picture's options.
pub const WALLPAPER_OPTIONS: &str = "regolith.wallpaper.options";
/// The resource giving the background colour without a picture.
pub const WALLPAPER_PRIMARY: &str = "regolith.wallpaper.color.primary";
const WALLPAPER_SECONDARY: &str = "regolith.wallpaper.color.secondary";
const WALLPAPER_SHADING: &str = "regolith.wallpaper.color.shading.type";

/// The interface steps in the loader's order: the resource and the key of
/// `org.gnome.desktop.interface` it sets.
pub const INTERFACE_STEPS: [(&str, &str); 6] = [
    ("gtk.theme_name", "gtk-theme"),
    ("gtk.icon_theme_name", "icon-theme"),
    ("gtk.font_name", "font-name"),
    ("gtk.document_font_name", "document-font-name"),
    ("gtk.monospace_font_name", "monospace-font-name"),
    ("gtk.color_scheme", "color-scheme"),
];

/// The keys of `org.gnome.desktop.background` the background step may
/// set.
pub const BACKGROUND_KEYS: [&str; 6] = [
    "picture-uri",
    "picture-uri-dark",
    "picture-options",
    "primary-color",
    "secondary-color",
    "color-shading-type",
];

/// One `gsettings set` the loader would run.
#[derive(Debug, Clone, PartialEq)]
pub struct Write {
    /// The schema.
    pub schema: &'static str,
    /// The key.
    pub key: &'static str,
    /// The value `gsettings set` would store.
    pub value: Value,
    /// The resource line the value comes from.
    pub source: Definition,
}

/// What one session's loader would write.
#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    /// The session.
    pub session: Session,
    /// The writes, in the loader's order.
    pub writes: Vec<Write>,
}

impl Prediction {
    /// The write of a key, if the loader makes one.
    pub fn get(&self, schema: &str, key: &str) -> Option<&Write> {
        self.writes
            .iter()
            .find(|w| w.schema == schema && w.key == key)
    }
}

/// A resource as the session's getter returns it, with the line that set
/// it; `None` when the value is empty or missing.
pub fn resource<'r>(resolved: &'r Resolved, key: &str) -> Option<(Vec<u8>, &'r Definition)> {
    let entry = resolved.lookup(key.as_bytes())?;
    let value = match resolved.session {
        Session::Sway => entry.definition.value.clone(),
        _ => xrm::xlib_value(&entry.definition.value),
    };
    (!value.is_empty()).then_some((value, &entry.definition))
}

/// The value `gsettings set` stores for `text`, or `None` when it refuses
/// it.
pub fn gsettings_value(key: &Key, text: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(text).ok()?;
    let value = match gvariant::parse(text, &key.ty) {
        Ok(value) => value,
        Err(_) if key.ty.as_str() == "s" && !text.starts_with(['\'', '"']) => {
            Value::String(text.to_owned())
        }
        Err(_) => return None,
    };
    key.check_strict(&value).ok()?;
    Some(value)
}

/// The wallpaper file a resource value names: a leading `~` replaced by
/// the home's text, then resolved inside the root with links followed.
/// `None` unless that ends at a regular file; a relative path, whose
/// meaning depends on the directory the loader happens to run in, resolves
/// to nothing.
pub fn wallpaper_path(fs: &RootFs, home: &HomeFiles, value: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(value).ok()?;
    let expanded = match text.strip_prefix('~') {
        Some(rest) => format!("{}{rest}", home.home.trim_end_matches('/')),
        None => text.to_owned(),
    };
    if !expanded.starts_with('/') {
        return None;
    }
    let path = fs.canonical(&expanded).ok().flatten()?;
    (fs.kind(&path).ok()? == FileKind::File).then(|| path.to_string_lossy().into_owned())
}

/// The `file://` URI the loader writes for an absolute path: every byte
/// outside `[A-Za-z0-9/._~-]` as `%XX`.
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'~' | b'-') {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// The path of a `file:` URI whose host is empty or `localhost`,
/// percent-decoded; `None` for anything else.
pub fn file_uri_path(uri: &str) -> Option<Vec<u8>> {
    let scheme = uri.get(..5)?;
    if !scheme.eq_ignore_ascii_case("file:") {
        return None;
    }
    let mut rest = &uri[5..];
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find('/')?;
        let host = &after[..end];
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        rest = &after[end..];
    }
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut path = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            path.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            path.push(bytes[i]);
            i += 1;
        }
    }
    Some(path)
}

/// Whether two values denote one picture: two `file:` URIs (host empty or
/// `localhost`) whose decoded paths are equal, or else equal values.
pub fn same_picture(a: &Value, b: &Value) -> bool {
    if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
        if let (Some(pa), Some(pb)) = (file_uri_path(a), file_uri_path(b)) {
            return pa == pb;
        }
    }
    a.same(b)
}

/// The loader's writes for one session, or `None` when the session's
/// loader is not the default one (or names no regular file in the root).
pub fn predict(
    fs: &RootFs,
    settings: &Settings,
    resources: &Resolved,
    home: &HomeFiles,
) -> Option<Prediction> {
    let (loader, _) = resource(resources, LOADER_KEY)?;
    if loader != DEFAULT_LOADER.as_bytes() || fs.kind(DEFAULT_LOADER).ok()? != FileKind::File {
        return None;
    }
    let mut run = Run {
        settings,
        resources,
        writes: Vec::new(),
    };
    run.load(fs, home);
    Some(Prediction {
        session: resources.session,
        writes: run.writes,
    })
}

/// Ends the loader: a value was refused or a key is missing.
struct Stopped;

struct Run<'a> {
    settings: &'a Settings,
    resources: &'a Resolved,
    writes: Vec<Write>,
}

impl Run<'_> {
    fn key(&self, schema: &str, key: &str) -> Option<&Key> {
        self.settings
            .key(schema, key)
            .filter(|(schema, _)| schema.path.is_some())
            .map(|(_, key)| key)
    }

    /// `gsettings set schema key text`.
    fn set(
        &mut self,
        schema: &'static str,
        key: &'static str,
        text: &[u8],
        source: &Definition,
    ) -> Result<(), Stopped> {
        let value = self
            .key(schema, key)
            .and_then(|k| gsettings_value(k, text))
            .ok_or(Stopped)?;
        self.writes.push(Write {
            schema,
            key,
            value,
            source: source.clone(),
        });
        Ok(())
    }

    fn load(&mut self, fs: &RootFs, home: &HomeFiles) {
        // A refused value ends the loader; what was written so far stays.
        let _ = self.interface().and_then(|()| self.background(fs, home));
    }

    fn interface(&mut self) -> Result<(), Stopped> {
        let resources = self.resources;
        for (name, key) in INTERFACE_STEPS {
            let Some((text, source)) = resource(resources, name) else {
                continue;
            };
            if key == "color-scheme" && self.key(INTERFACE, key).is_none() {
                continue;
            }
            self.set(INTERFACE, key, &text, source)?;
        }
        Ok(())
    }

    fn background(&mut self, fs: &RootFs, home: &HomeFiles) -> Result<(), Stopped> {
        let resources = self.resources;
        if let Some((file, file_line)) = resource(resources, WALLPAPER_FILE) {
            let Some(path) = wallpaper_path(fs, home, &file) else {
                return Ok(());
            };
            let uri = file_uri(&path);
            self.set(BACKGROUND, "picture-uri", uri.as_bytes(), file_line)?;
            if self.key(BACKGROUND, "picture-uri-dark").is_some() {
                self.set(BACKGROUND, "picture-uri-dark", uri.as_bytes(), file_line)?;
            }
            match resource(resources, WALLPAPER_OPTIONS) {
                Some((options, line)) => self.set(BACKGROUND, "picture-options", &options, line),
                None => self.set(BACKGROUND, "picture-options", b"wallpaper", file_line),
            }
        } else if let Some((primary, primary_line)) = resource(resources, WALLPAPER_PRIMARY) {
            self.set(BACKGROUND, "picture-options", b"none", primary_line)?;
            self.set(BACKGROUND, "picture-uri", b"none", primary_line)?;
            self.set(BACKGROUND, "primary-color", &primary, primary_line)?;
            match (
                resource(resources, WALLPAPER_SECONDARY),
                resource(resources, WALLPAPER_SHADING),
            ) {
                (Some((secondary, secondary_line)), Some((shading, shading_line))) => {
                    self.set(BACKGROUND, "secondary-color", &secondary, secondary_line)?;
                    self.set(BACKGROUND, "color-shading-type", &shading, shading_line)
                }
                _ => self.set(BACKGROUND, "color-shading-type", b"solid", primary_line),
            }
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;
    use crate::xres::session;

    const HOME: &str = "/home/user";

    const SCHEMAS: &str = r#"<schemalist>
  <enum id="scheme"><value nick="default" value="0"/><value nick="prefer-dark" value="1"/><value nick="prefer-light" value="2"/></enum>
  <enum id="options"><value nick="none" value="0"/><value nick="wallpaper" value="1"/><value nick="zoom" value="5"/></enum>
  <enum id="shading"><value nick="solid" value="0"/><value nick="vertical" value="1"/><value nick="horizontal" value="2"/></enum>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="gtk-theme" type="s"><default>'Adwaita'</default></key>
    <key name="icon-theme" type="s"><default>'Adwaita'</default></key>
    <key name="font-name" type="s"><default>'Sans 11'</default></key>
    <key name="document-font-name" type="s"><default>'Sans 11'</default></key>
    <key name="monospace-font-name" type="s"><default>'Mono 11'</default></key>
    <key name="color-scheme" enum="scheme"><default>'default'</default></key>
  </schema>
  <schema id="org.gnome.desktop.background" path="/org/gnome/desktop/background/">
    <key name="picture-uri" type="s"><default>''</default></key>
    <key name="picture-uri-dark" type="s"><default>''</default></key>
    <key name="picture-options" enum="options"><default>'zoom'</default></key>
    <key name="primary-color" type="s"><default>'#000000'</default></key>
    <key name="secondary-color" type="s"><default>'#000000'</default></key>
    <key name="color-shading-type" enum="shading"><default>'solid'</default></key>
  </schema>
</schemalist>
"#;

    fn tree(look: &str) -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/glib-2.0/schemas/org.gnome.desktop.gschema.xml",
            SCHEMAS,
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(DEFAULT_LOADER, "load_look() { :; }\n")
        .file(
            "/usr/share/regolith-look/default/root",
            format!("regolith.look.loader: {DEFAULT_LOADER}\n{look}"),
        )
        .dir(&format!("{HOME}/.config/regolith3"));
        tree
    }

    fn predictions(tree: &TempTree) -> (Option<Prediction>, Option<Prediction>) {
        let fs = RootFs::new(tree.root()).unwrap();
        let home = HomeFiles::new(HOME);
        let settings = Settings::load(&fs, Some(HOME)).unwrap();
        let one = |s| {
            let resolved = session::resolve(&fs, Some(&home), s);
            predict(&fs, &settings, &resolved, &home)
        };
        (one(Session::I3), one(Session::Sway))
    }

    fn writes(p: &Option<Prediction>) -> Vec<(&str, String)> {
        p.as_ref()
            .unwrap()
            .writes
            .iter()
            .map(|w| (w.key, w.value.print()))
            .collect()
    }

    #[test]
    fn the_default_look_writes_its_theme_fonts_and_colours() {
        let tree = tree(
            "gtk.theme_name: Adwaita-dark\ngtk.icon_theme_name: hicolor\ngtk.font_name: Bitstream Vera Sans 11\n\
             gtk.color_scheme: prefer-dark\nregolith.wallpaper.file:\nregolith.wallpaper.color.primary: #9A9996\n\
             regolith.wallpaper.color.secondary: #B8B8B8\nregolith.wallpaper.color.shading.type: vertical\n",
        );
        let (i3, sway) = predictions(&tree);
        let expected = [
            ("gtk-theme", "'Adwaita-dark'".to_owned()),
            ("icon-theme", "'hicolor'".into()),
            ("font-name", "'Bitstream Vera Sans 11'".into()),
            ("color-scheme", "'prefer-dark'".into()),
            ("picture-options", "'none'".into()),
            ("picture-uri", "'none'".into()),
            ("primary-color", "'#9A9996'".into()),
            ("secondary-color", "'#B8B8B8'".into()),
            ("color-shading-type", "'vertical'".into()),
        ];
        assert_eq!(writes(&i3), expected);
        assert_eq!(writes(&sway), expected);
        let source = &i3.unwrap().writes[0].source;
        assert_eq!(source.path, "/usr/share/regolith-look/default/root");
        assert_eq!(source.line, 2);
    }

    #[test]
    fn getters_and_the_stop_rule() {
        let tree = tree(
            "gtk.theme_name: \"Nordic\"\ngtk*icon_theme_name: Pattern\ngtk.color_scheme: Prefer-Dark\n\
             regolith.wallpaper.color.primary: #000000\n",
        );
        let (i3, sway) = predictions(&tree);
        assert_eq!(
            writes(&i3),
            [
                ("gtk-theme", "'Nordic'".to_owned()),
                ("icon-theme", "'Pattern'".into())
            ]
        );
        assert_eq!(writes(&sway), [("gtk-theme", "'Nordic'".to_owned())]);
        // A text starting with a quote that does not parse is refused.
        let tree = self::tree("gtk.theme_name: 'Nordic\ngtk.icon_theme_name: x\n");
        let (i3, _) = predictions(&tree);
        assert!(i3.unwrap().writes.is_empty());
    }

    #[test]
    fn the_wallpaper_file_with_the_tilde_rule() {
        let tree = tree(
            "regolith.wallpaper.file: ~/Pictures/it's (1).jpg\nregolith.wallpaper.color.primary: #000000\n",
        );
        tree.file(&format!("{HOME}/Pictures/it's (1).jpg"), "x");
        let (i3, sway) = predictions(&tree);
        let uri = "'file:///home/user/Pictures/it%27s%20%281%29.jpg'".to_owned();
        let expected = [
            ("picture-uri", uri.clone()),
            ("picture-uri-dark", uri),
            ("picture-options", "'wallpaper'".to_owned()),
        ];
        assert_eq!(writes(&i3), expected);
        assert_eq!(writes(&sway), expected);
        // A file that is not there: nothing at all, not even the colour.
        let tree = self::tree(
            "regolith.wallpaper.file: ~/gone.jpg\nregolith.wallpaper.color.primary: #000000\n",
        );
        assert!(predictions(&tree).0.unwrap().writes.is_empty());
    }

    #[test]
    fn another_loader_predicts_nothing() {
        let tree = tree("regolith.look.loader: /home/user/my_loader.sh\ngtk.theme_name: x\n");
        tree.file("/home/user/my_loader.sh", "");
        assert_eq!(predictions(&tree), (None, None));
    }

    #[test]
    fn uris_and_picture_equality() {
        assert_eq!(file_uri("/a b/é%#"), "file:///a%20b/%C3%A9%25%23");
        assert_eq!(
            file_uri_path("file:///a%20b/it's%20(1)").as_deref(),
            Some(&b"/a b/it's (1)"[..])
        );
        assert_eq!(
            file_uri_path("FILE://localhost/x").as_deref(),
            Some(&b"/x"[..])
        );
        assert_eq!(file_uri_path("file://host/x"), None);
        assert_eq!(file_uri_path("file:///bad%2"), None);
        assert_eq!(file_uri_path("none"), None);
        let s = |t: &str| Value::String(t.into());
        assert!(same_picture(
            &s("file:///p/it%27s.jpg"),
            &s("file:///p/it's.jpg")
        ));
        assert!(!same_picture(&s("none"), &s("file:///none")));
        assert!(same_picture(&s("none"), &s("none")));
    }
}
