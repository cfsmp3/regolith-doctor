//! The settings paths a Regolith session gets from its modeled XDG variables.

use std::collections::BTreeSet;
use std::fmt;

use super::env::{Value, Vars};
use super::{Inputs, Spec};
use crate::finding::Session;
use crate::registry::Context;
use crate::rootfs::RootFs;
use crate::xres::session::HomeFiles;

/// The role of the settings directory that supplied a file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// The user's settings directory.
    User,
    /// An administrator's settings directory, inside the inspected root.
    Administrator(String),
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User => f.write_str("user"),
            Self::Administrator(dir) => write!(f, "administrator {dir}"),
        }
    }
}

/// Administrator directories in priority order and the optional user directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layers {
    /// Most important administrator directory first.
    pub administrators: Vec<String>,
    /// Writable user settings, if the user layer can be determined.
    pub user: Option<String>,
}

/// The Regolith administrator or user layer beneath an XDG directory.
pub fn settings_dir(base: &str) -> String {
    format!("{}/regolith3", base.strip_suffix('/').unwrap_or(base))
}

impl Layers {
    /// The layer list derived from the session scope, before window manager exports.
    pub fn from_vars(session: Session, home: Option<&str>, vars: &Vars) -> Self {
        let dirs = match vars.get("XDG_CONFIG_DIRS").map(|var| &var.value) {
            Some(Value::Set(value)) if !value.is_empty() => value,
            Some(Value::Unknown) => match session {
                Session::Sway => "/etc/xdg/xdg-regolith-wayland:/etc/xdg",
                _ => "/etc/xdg/xdg-regolith-x11:/etc/xdg",
            },
            _ => super::DEFAULT_CONFIG_DIRS,
        };
        let mut seen = BTreeSet::new();
        let administrators = dirs
            .split(':')
            .filter(|dir| dir.starts_with('/'))
            .map(settings_dir)
            .filter(|dir| seen.insert(dir.clone()))
            .collect();
        let user = vars
            .get("XDG_CONFIG_HOME")
            .and_then(|var| var.value.text())
            .filter(|dir| dir.starts_with('/'))
            .map(settings_dir)
            .or_else(|| home.map(|home| super::join(home, ".config/regolith3")));
        Self {
            administrators,
            user,
        }
    }

    /// The fixed settings directory used by the builtin launchers.
    pub fn builtin(home: Option<&str>) -> Self {
        Self {
            administrators: Vec::new(),
            user: home.map(|home| super::join(home, ".config/regolith3")),
        }
    }

    /// Resolve the list for the same user and session as the caller.
    pub fn for_context(cx: &Context, session: Session) -> Self {
        Self::for_context_with_layout(cx, session).0
    }

    pub(crate) fn for_context_with_layout(cx: &Context, session: Session) -> (Self, bool) {
        let home = cx.home.as_deref().and_then(std::path::Path::to_str);
        let resolved = Spec::of(session).and_then(|spec| {
            let inputs = Inputs::read(cx).ok()?;
            if inputs.builtin_spec(spec).ok().flatten().is_some() {
                return Some((Self::builtin(home), true));
            }
            let (desktops, from) = super::desktop_list(&inputs.fs, spec).ok()?;
            let env = super::env::Environment::build_scopes(
                &inputs,
                spec,
                &desktops,
                from.is_some(),
                None,
                false,
            )
            .ok()?;
            Some((Self::from_vars(session, home, &env.session), false))
        });
        resolved.unwrap_or_else(|| (Self::from_vars(session, home, &Vars::new()), false))
    }

    /// Resolve for a file-based caller that already has a root and home.
    pub fn for_home(fs: &RootFs, home: Option<&HomeFiles>, session: Session) -> Self {
        let mut cx = Context::new(fs.clone());
        cx.home = home.map(|home| home.home.clone().into());
        Self::for_context(&cx, session)
    }

    /// The user first, then the administrators in priority order.
    pub fn priority(&self) -> impl DoubleEndedIterator<Item = (&str, Layer)> {
        self.user
            .iter()
            .map(|dir| (dir.as_str(), Layer::User))
            .chain(
                self.administrators
                    .iter()
                    .map(|dir| (dir.as_str(), Layer::Administrator(dir.clone()))),
            )
    }

    /// The user destination for a layered path.
    pub fn user_path(&self, relative: &str) -> Option<String> {
        self.user.as_ref().map(|dir| format!("{dir}/{relative}"))
    }

    /// Classify a layered path, preferring its user role when both apply.
    pub fn layer_of(&self, path: &str) -> Option<Layer> {
        self.priority().find_map(|(dir, layer)| {
            let relative = path.strip_prefix(dir)?.strip_prefix('/')?;
            let ordinary = matches!(
                relative,
                "Xresources"
                    | "Xresources.d"
                    | "looks"
                    | "i3/config"
                    | "sway/config"
                    | "i3/env"
                    | "sway/env"
            ) || relative.starts_with("Xresources.d/")
                || relative.starts_with("looks/");
            (ordinary || layer == Layer::User && relative == "flags").then_some(layer)
        })
    }
}

/// Shell `-f` and `-r` for settings under the inspected root.
pub fn readable_file(fs: &RootFs, path: &str) -> bool {
    fs.open(path).is_ok_and(|file| file.is_some())
}

/// The settings subdirectory for a window manager.
pub fn wm_dir(session: Session) -> &'static str {
    match session {
        Session::Sway => "sway",
        _ => "i3",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::env::Var;

    #[test]
    fn layer_roles_and_order_come_from_modeled_variables() {
        let vars = Vars::from([
            (
                "XDG_CONFIG_HOME".to_owned(),
                Var {
                    value: Value::Set("/user/".into()),
                    origin: Vec::new(),
                },
            ),
            (
                "XDG_CONFIG_DIRS".to_owned(),
                Var {
                    value: Value::Set("/site/:/user::relative:/site".into()),
                    origin: Vec::new(),
                },
            ),
        ]);
        let layers = Layers::from_vars(Session::Sway, Some("/home/user"), &vars);
        assert_eq!(
            layers.administrators,
            ["/site/regolith3", "/user/regolith3"]
        );
        assert_eq!(
            layers.user_path("Xresources").as_deref(),
            Some("/user/regolith3/Xresources")
        );
        let priority = layers.priority().collect::<Vec<_>>();
        assert_eq!(priority[0], ("/user/regolith3", Layer::User));
        assert_eq!(priority[2].1.to_string(), "administrator /user/regolith3");
        assert_eq!(layers.layer_of("/user/regolith3/flags"), Some(Layer::User));
        assert_eq!(layers.layer_of("/site/regolith3/flags"), None);
    }

    #[test]
    fn unknown_config_dirs_use_the_sessions_launcher() {
        let vars = Vars::from([(
            "XDG_CONFIG_DIRS".to_owned(),
            Var {
                value: Value::Unknown,
                origin: Vec::new(),
            },
        )]);
        let i3 = Layers::from_vars(Session::I3, None, &vars);
        let sway = Layers::from_vars(Session::Sway, Some("/home/user"), &vars);
        assert_eq!(i3.administrators[0], "/etc/xdg/xdg-regolith-x11/regolith3");
        assert_eq!(
            sway.administrators[0],
            "/etc/xdg/xdg-regolith-wayland/regolith3"
        );
        assert_eq!(i3.user, None);
        assert_eq!(sway.user.as_deref(), Some("/home/user/.config/regolith3"));
    }
}
