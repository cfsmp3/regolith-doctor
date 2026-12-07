//! Resolution against small trees: override sections, databases, locks,
//! invalid values and schema directories.

use super::*;
use crate::gvariant::Type;
use crate::testutil::{TempTree, gvdb, variant};

const DIR: &str = "/usr/share/glib-2.0/schemas";

const SCHEMA: &str = "<schemalist>
  <enum id='t.E'><value nick='zero' value='0'/><value nick='one' value='1'/><value nick='seven' value='7'/></enum>
  <flags id='t.F'><value nick='fa' value='1'/><value nick='fb' value='2'/></flags>
  <schema id='t' path='/t/'>
    <key name='s' type='s'>
      <default>'base'</default>
    </key>
    <key name='e' enum='t.E'><default>'one'</default>
      <aliases><alias value='7x' target='seven'/></aliases></key>
    <key name='f' flags='t.F'><default>['fa']</default>
      <aliases><alias value='xa' target='fa'/></aliases></key>
    <key name='r' type='i'><range min='1' max='10'/><default>5</default></key>
    <key name='u' type='u'><default>300</default></key>
  </schema>
  <schema id='t.reloc'><key name='k' type='s'><default>'rd'</default></key></schema>
</schemalist>
";

fn strs(items: &[&str]) -> Value {
    Value::Array(
        Type::parse("as").unwrap(),
        items.iter().map(|s| Value::String((*s).into())).collect(),
    )
}

fn tree() -> TempTree {
    let tree = TempTree::new();
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(&format!("{DIR}/t.gschema.xml"), SCHEMA)
        .file(
            &format!("{DIR}/10_a.gschema.override"),
            "[t]\ns='generic'\n[t:Beta]\ns='beta'\nr=7\n",
        )
        .file(
            &format!("{DIR}/20_b.gschema.override"),
            "[t:Alpha]\ns='alpha'\nr=99\n[t]\nzz='unknown key'\n[nope]\nk='no schema'\n",
        )
        .file(
            &format!("{DIR}/30_c.gschema.override"),
            "[t]\n; not a comment\ns='broken'\n",
        )
        .file(&format!("{DIR}/40.override"), "[t]\ns='wrong suffix'\n");
    tree
}

fn load(tree: &TempTree, home: Option<&str>) -> Settings {
    Settings::load(&RootFs::new(tree.root()).unwrap(), home).unwrap()
}

fn get(settings: &Settings, key: &str, desktops: &[&str]) -> Resolved {
    let (schema, k) = settings.key("t", key).unwrap();
    let desktops: Vec<String> = desktops.iter().map(|d| (*d).to_owned()).collect();
    settings.resolve(schema, "/t/", k, &desktops)
}

#[test]
fn override_sections_follow_the_desktop_list() {
    let tree = tree();
    let settings = load(&tree, None);
    let alpha_beta = get(&settings, "s", &["Alpha", "Beta"]);
    assert_eq!(alpha_beta.value, Value::String("alpha".into()));
    assert_eq!(
        alpha_beta.origin,
        Origin::Override {
            path: format!("{DIR}/20_b.gschema.override"),
            line: 2,
            desktop: Some("Alpha".into()),
        }
    );
    assert_eq!(
        get(&settings, "s", &["Beta", "Alpha"]).value,
        Value::String("beta".into())
    );
    assert_eq!(
        get(&settings, "s", &["Gamma"]).value,
        Value::String("generic".into())
    );
    assert_eq!(
        get(&settings, "s", &["alpha"]).value,
        Value::String("generic".into())
    );
    // 99 is out of range, so Alpha has no value for r and Beta's applies.
    assert_eq!(
        get(&settings, "r", &["Alpha", "Beta"]).value,
        Value::Int32(7)
    );
    let default = get(&settings, "u", &["Alpha"]);
    assert_eq!(default.value.print(), "uint32 300");
    assert_eq!(
        default.origin,
        Origin::Default {
            path: format!("{DIR}/t.gschema.xml"),
            line: 13,
        }
    );
}

#[test]
fn databases_locks_and_invalid_values() {
    let tree = tree();
    tree.file(
        "/home/user/.config/dconf/user",
        gvdb(
            &[
                ("/t/s", variant(&Value::String("mine".into()))),
                ("/t/r", variant(&Value::Int64(5))),
                ("/t/e", variant(&Value::String("7x".into()))),
                ("/t/f", variant(&strs(&["xa", "fa", "fb"]))),
                ("/t/u", variant(&Value::Uint32(9))),
            ],
            &[],
        ),
    )
    .file(
        "/etc/dconf/db/site",
        gvdb(
            &[
                ("/t/r", variant(&Value::Int32(3))),
                ("/t/u", variant(&Value::Uint32(42))),
            ],
            &["/t/u"],
        ),
    )
    .file(
        "/etc/dconf/profile/user",
        "user-db:user # comment\n\nsystem-db:site\n",
    );
    let settings = load(&tree, Some("/home/user"));
    let user = "/home/user/.config/dconf/user";
    let s = get(&settings, "s", &["Alpha"]);
    assert_eq!(s.value, Value::String("mine".into()));
    assert_eq!(s.origin, Origin::User { path: user.into() });
    // A wrong type hides the lower database: the default applies.
    let r = get(&settings, "r", &["Gamma"]);
    assert_eq!(r.value, Value::Int32(5));
    assert!(matches!(r.origin, Origin::Default { .. }));
    assert_eq!(r.ignored.len(), 1);
    assert_eq!(r.ignored[0].reason.as_str(), "type");
    assert_eq!(
        get(&settings, "e", &[]).value,
        Value::String("seven".into())
    );
    assert_eq!(get(&settings, "f", &[]).value.print(), "['fa', 'fa', 'fb']");
    let u = get(&settings, "u", &[]);
    assert_eq!(u.value, Value::Uint32(42));
    assert_eq!(
        u.origin,
        Origin::Database {
            path: "/etc/dconf/db/site".into(),
            locked: true,
        }
    );
    assert!(u.locked);
    assert_eq!(u.ignored[0].reason, IgnoreReason::Locked);
    assert_eq!(settings.user_value("/t/r"), Some(Value::Int64(5)));
}

#[test]
fn without_a_home_there_is_no_user_layer_but_locks_still_count() {
    let tree = tree();
    tree.file(
        "/etc/dconf/db/site",
        gvdb(
            &[("/t/s", variant(&Value::String("site".into())))],
            &["/t/s"],
        ),
    )
    .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n");
    let settings = load(&tree, None);
    assert!(settings.profile.user_database().is_none());
    assert_eq!(get(&settings, "s", &[]).value, Value::String("site".into()));
}

#[test]
fn first_directory_defines_the_whole_schema() {
    let tree = tree();
    let local = "/usr/local/share/glib-2.0/schemas";
    tree.file(
        &format!("{local}/t.gschema.xml"),
        "<schemalist><schema id='t' path='/t/'><key name='s' type='s'><default>'local'</default></key></schema></schemalist>",
    );
    // Without gschemas.compiled the directory does not count.
    assert_eq!(load(&tree, None).schema("t").unwrap().keys.len(), 5);
    tree.file(&format!("{local}/gschemas.compiled"), "");
    let settings = load(&tree, None);
    let schema = settings.schema("t").unwrap();
    assert_eq!(schema.keys.len(), 1);
    // The other directory's overrides do not reach it.
    assert_eq!(
        get(&settings, "s", &["Alpha"]).value,
        Value::String("local".into())
    );
}

#[test]
fn translated_defaults_take_no_desktop_overrides() {
    let tree = TempTree::new();
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(
            &format!("{DIR}/t.gschema.xml"),
            "<schemalist gettext-domain='x'><schema id='t' path='/t/'>\
             <key name='a' type='s'><default l10n='messages'>'a'</default></key>\
             <key name='b' type='s'><default l10n='messages'>'b'</default></key>\
             </schema></schemalist>",
        )
        .file(
            &format!("{DIR}/z.gschema.override"),
            "[t]\na='generic'\n[t:X]\nb='desktop'\n",
        );
    let settings = load(&tree, None);
    let (schema, a) = settings.key("t", "a").unwrap();
    let (_, b) = settings.key("t", "b").unwrap();
    let x = ["X".to_owned()];
    assert_eq!(
        settings.resolve(schema, "/t/", a, &x).value,
        Value::String("generic".into())
    );
    assert_eq!(
        settings.resolve(schema, "/t/", b, &x).value,
        Value::String("b".into())
    );
}

#[test]
fn enum_files_are_read_before_schema_files() {
    let tree = TempTree::new();
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(
            &format!("{DIR}/a.gschema.xml"),
            "<schemalist><schema id='a' path='/a/'><key name='k' enum='z.E'><default>'two'</default></key></schema></schemalist>",
        )
        .file(
            &format!("{DIR}/z.enums.xml"),
            "<schemalist><enum id='z.E'><value nick='one' value='1'/><value nick='two' value='2'/></enum></schemalist>",
        )
        .file(
            &format!("{DIR}/b.gschema.xml"),
            "<schemalist><schema id='b' path='/b/'><key name='k' enum='c.E'><default>'x1'</default></key></schema></schemalist>",
        )
        .file(
            &format!("{DIR}/c.gschema.xml"),
            "<schemalist><enum id='c.E'><value nick='x1' value='1'/></enum></schemalist>",
        );
    let settings = load(&tree, None);
    assert_eq!(settings.key("a", "k").unwrap().1.kind, KeyKind::Enum);
    // An enum of a later schema file is not defined yet.
    assert!(settings.schema("b").is_none());
}

#[test]
fn relocatable_schemas_resolve_at_their_path() {
    let tree = tree();
    tree.file(
        "/home/user/.config/dconf/user",
        gvdb(
            &[("/p/q/k", variant(&Value::String("at path".into())))],
            &[],
        ),
    );
    let settings = load(&tree, Some("/home/user"));
    let (schema, key) = settings.key("t.reloc", "k").unwrap();
    assert_eq!(schema.path, None);
    let found = settings.resolve(schema, "/p/q/", key, &[]);
    assert_eq!(found.value, Value::String("at path".into()));
    let other = settings.resolve(schema, "/p/r/", key, &[]);
    assert_eq!(other.value, Value::String("rd".into()));
    assert!(is_valid_path("/p/q/"));
    assert!(!is_valid_path("/p/q"));
    assert!(!is_valid_path("/p//q/"));
}

#[test]
fn profile_lines_name_user_system_and_file_databases() {
    let tree = TempTree::new();
    tree.file(
        "/etc/dconf/profile/user",
        "user-db:\n  user-db:me  # mine\nservice-db:keyfile/user\nfile-db:/srv/site.db\nfile-db:relative\nsystem-db:local\nno colon\n",
    )
    .file("/srv/site.db", gvdb(&[("/t/s", variant(&Value::String("file".into())))], &[]));
    let profile = Profile::load(&RootFs::new(tree.root()).unwrap(), Some("/home/u/")).unwrap();
    assert_eq!(profile.file.as_deref(), Some("/etc/dconf/profile/user"));
    let found: Vec<(DatabaseKind, Option<&str>)> = profile
        .databases
        .iter()
        .map(|db| (db.kind, db.path.as_deref()))
        .collect();
    assert_eq!(
        found,
        [
            (DatabaseKind::User, Some("/home/u/.config/dconf/me")),
            (DatabaseKind::File, Some("/srv/site.db")),
            (DatabaseKind::File, None),
            (DatabaseKind::System, Some("/etc/dconf/db/local")),
        ]
    );
    assert_eq!(
        profile.databases[1].value("/t/s"),
        Some(Value::String("file".into()))
    );
    assert_eq!(profile.databases[2].value("/t/s"), None);
}

#[test]
fn layers_leave_out_the_databases_or_the_users_own() {
    let tree = tree();
    tree.file(
        "/home/user/.config/dconf/user",
        gvdb(&[("/t/s", variant(&Value::String("mine".into())))], &[]),
    )
    .file(
        "/etc/dconf/db/site",
        gvdb(&[("/t/s", variant(&Value::String("site".into())))], &[]),
    )
    .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n");
    let settings = load(&tree, Some("/home/user"));
    let (schema, key) = settings.key("t", "s").unwrap();
    let resolve = |databases: bool, user: bool| {
        let layers = Layers {
            databases,
            user,
            ..Layers::default()
        };
        settings.resolve_with(schema, "/t/", key, &[], layers).value
    };
    assert_eq!(resolve(true, true), Value::String("mine".into()));
    assert_eq!(resolve(true, false), Value::String("site".into()));
    assert_eq!(resolve(false, true), Value::String("generic".into()));
    assert_eq!(IgnoreReason::Locked.as_str(), "locked");
}

#[test]
fn files_that_cannot_be_read_and_override_values_that_do_not_count() {
    let tree = tree();
    tree.link(&format!("{DIR}/gone.gschema.xml"), "nowhere")
        .link(&format!("{DIR}/50_gone.gschema.override"), "nowhere")
        .file(
            &format!("{DIR}/60_d.gschema.override"),
            "[t]\ns[de]='translated'\nu='not a number'\n",
        );
    let settings = load(&tree, None);
    // Neither the translated value nor the one of another type counts.
    assert_eq!(
        get(&settings, "s", &[]).value,
        Value::String("generic".into())
    );
    assert_eq!(get(&settings, "u", &[]).value, Value::Uint32(300));
}
