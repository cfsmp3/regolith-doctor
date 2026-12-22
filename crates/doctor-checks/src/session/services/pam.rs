//! The auth rules reached from a display manager's PAM service.

use std::collections::BTreeSet;
use std::path::PathBuf;

use doctor_core::session::{dm::Starter, join};
use doctor_core::wm::base_name;
use doctor_core::{Evidence, FileKind, FsError, RootFs};

const PAM_DIRS: [&str; 2] = ["/etc/pam.d", "/usr/lib/pam.d"];
const SECURITY_DIRS: [&str; 5] = [
    "/usr/lib64/security",
    "/usr/lib/x86_64-linux-gnu/security",
    "/lib/x86_64-linux-gnu/security",
    "/usr/lib/security",
    "/lib/security",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Provider {
    GnomeKeyring,
    Oo7,
}

impl Provider {
    pub(super) fn module(self) -> &'static str {
        match self {
            Self::GnomeKeyring => "pam_gnome_keyring.so",
            Self::Oo7 => "pam_oo7.so",
        }
    }
}

pub(super) fn login_service(fs: &RootFs) -> Result<Option<&'static str>, FsError> {
    let Starter::Unit {
        present: true,
        program: Some((program, _)),
        ..
    } = Starter::read(fs)?
    else {
        return Ok(None);
    };
    Ok(match base_name(&program) {
        "gdm" | "gdm3" => Some("gdm-password"),
        "lightdm" => Some("lightdm"),
        "sddm" => Some("sddm"),
        _ => None,
    })
}

pub(super) struct Stack {
    pub(super) path: String,
    pub(super) gnome: Option<Evidence>,
    pub(super) oo7: Option<Evidence>,
}

enum Item {
    Include(String),
    Unlock(Provider, Evidence),
}

impl Stack {
    pub(super) fn read(fs: &RootFs, service: &str) -> Result<Self, FsError> {
        let file = pam_file(fs, service)?;
        let mut stack = Self {
            path: file.unwrap_or_else(|| join(PAM_DIRS[0], service)),
            gnome: None,
            oo7: None,
        };
        let mut seen = BTreeSet::new();
        let mut pending = vec![Item::Include(service.to_owned())];
        while let Some(item) = pending.pop() {
            match item {
                Item::Include(name) => {
                    let Some(path) = pam_file(fs, &name)? else {
                        continue;
                    };
                    let canonical = fs.canonical(&path)?.unwrap_or_else(|| PathBuf::from(&path));
                    if !seen.insert(canonical) {
                        continue;
                    }
                    let text = fs.read_to_string(&path)?.unwrap_or_default();
                    let items: Vec<_> = text
                        .lines()
                        .enumerate()
                        .filter_map(|(i, line)| match rule(line, service)? {
                            Rule::Include(name) => Some(Item::Include(name.to_owned())),
                            Rule::Unlock(provider) => Some(Item::Unlock(
                                provider,
                                Evidence::file(&path)
                                    .at_line(i as u32 + 1)
                                    .with_note(format!("auth invokes {}", provider.module())),
                            )),
                        })
                        .collect();
                    pending.extend(items.into_iter().rev());
                }
                Item::Unlock(provider, evidence) => {
                    let slot = match provider {
                        Provider::GnomeKeyring => &mut stack.gnome,
                        Provider::Oo7 => &mut stack.oo7,
                    };
                    if slot.is_none() && module_present(fs, provider)? {
                        *slot = Some(evidence);
                    }
                }
            }
        }
        Ok(stack)
    }
}

fn pam_file(fs: &RootFs, name: &str) -> Result<Option<String>, FsError> {
    if name.is_empty() || name.contains('/') || matches!(name, "." | "..") {
        return Ok(None);
    }
    for dir in PAM_DIRS {
        let path = join(dir, name);
        if fs.kind(&path)? == FileKind::File {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn module_present(fs: &RootFs, provider: Provider) -> Result<bool, FsError> {
    for dir in SECURITY_DIRS {
        if fs.kind(join(dir, provider.module()))? == FileKind::File {
            return Ok(true);
        }
    }
    Ok(false)
}

enum Rule<'a> {
    Include(&'a str),
    Unlock(Provider),
}

fn rule<'a>(line: &'a str, service: &str) -> Option<Rule<'a>> {
    let line = line.split('#').next()?.trim();
    let (kind, rest) = line.split_once(char::is_whitespace)?;
    if kind == "@include" {
        return rest.split_whitespace().next().map(Rule::Include);
    }
    if !matches!(kind, "auth" | "-auth") {
        return None;
    }
    let rest = rest.trim_start();
    let (control, rest) = if rest.starts_with('[') {
        let (_, rest) = rest.split_once(']')?;
        ("", rest)
    } else {
        rest.split_once(char::is_whitespace)?
    };
    let mut words = rest.split_whitespace();
    let module = words.next()?;
    if matches!(control, "include" | "substack") {
        return Some(Rule::Include(module));
    }
    let name = if module.starts_with('/') {
        base_name(module)
    } else {
        module
    };
    let provider = match name {
        "pam_gnome_keyring.so" => Provider::GnomeKeyring,
        "pam_oo7.so" => Provider::Oo7,
        _ => return None,
    };
    words
        .all(|arg| {
            arg.strip_prefix("only_if=")
                .is_none_or(|list| list.split(',').any(|name| name == service))
        })
        .then_some(Rule::Unlock(provider))
}

#[cfg(test)]
mod tests {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn fallback_stack_follows_includes_and_substacks_through_a_cycle() {
        let tree = TempTree::new();
        tree.file("/usr/lib/pam.d/gdm-password", "auth include common-auth\n")
            .file(
                "/etc/pam.d/common-auth",
                "auth substack shared\nauth include gdm-password\n@include extra-auth\n",
            )
            .file(
                "/usr/lib/pam.d/shared",
                "# shared rules\nauth optional pam_oo7.so\n",
            )
            .file(
                "/etc/pam.d/extra-auth",
                "auth optional pam_gnome_keyring.so\n",
            )
            .file("/usr/lib64/security/pam_oo7.so", "")
            .file("/usr/lib/security/pam_gnome_keyring.so", "");
        let fs = RootFs::new(tree.root()).unwrap();
        let stack = Stack::read(&fs, "gdm-password").unwrap();
        assert_eq!(stack.path, "/usr/lib/pam.d/gdm-password");
        let oo7 = stack.oo7.unwrap();
        assert_eq!(oo7.path.as_deref(), Some("/usr/lib/pam.d/shared"));
        assert_eq!(oo7.line, Some(2));
        let gnome = stack.gnome.unwrap();
        assert_eq!(gnome.path.as_deref(), Some("/etc/pam.d/extra-auth"));
        assert_eq!(gnome.line, Some(1));
    }

    #[test]
    fn only_if_uses_the_login_service_and_an_installed_module() {
        let tree = TempTree::new();
        tree.file("/etc/pam.d/lightdm", "auth include login-auth\n")
            .file(
                "/etc/pam.d/login-auth",
                "auth optional pam_oo7.so only_if=login-auth\nauth [success=ok default=ignore] pam_oo7.so only_if=gdm-password,lightdm\nauth optional pam_gnome_keyring.so\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(Stack::read(&fs, "lightdm").unwrap().oo7.is_none());
        tree.file("/usr/lib/x86_64-linux-gnu/security/pam_oo7.so", "");
        let stack = Stack::read(&fs, "lightdm").unwrap();
        assert_eq!(stack.oo7.unwrap().line, Some(2));
        assert!(stack.gnome.is_none());
    }

    #[test]
    fn display_manager_program_selects_the_login_auth_stack() {
        let tree = TempTree::new();
        let unit = "/etc/systemd/system/display-manager.service";
        let fs = RootFs::new(tree.root()).unwrap();
        for (program, service) in [
            ("/usr/bin/gdm", Some("gdm-password")),
            ("/usr/sbin/gdm3", Some("gdm-password")),
            ("/usr/bin/sddm", Some("sddm")),
            ("/usr/bin/greetd", None),
        ] {
            tree.file(unit, format!("[Service]\nExecStart={program}\n"))
                .file(program, "#!/bin/sh\n");
            set_permissions(tree.path(program), Permissions::from_mode(0o755)).unwrap();
            assert_eq!(login_service(&fs).unwrap(), service, "{program}");
        }
    }

    #[test]
    fn only_auth_rules_and_pam_service_names_can_supply_an_unlock() {
        let tree = TempTree::new();
        let config = "/etc/pam.d/sddm";
        tree.file(
            config,
            "session optional pam_oo7.so\nauth include ../secret\nauth optional pam_unix.so\n-auth [success=ok default=ignore] /usr/lib64/security/pam_oo7.so only_if=sddm\n",
        )
        .file("/etc/secret", "auth optional pam_gnome_keyring.so\n")
        .file("/usr/lib64/security/pam_gnome_keyring.so", "")
        .file("/usr/lib64/security/pam_oo7.so", "");
        let fs = RootFs::new(tree.root()).unwrap();
        let stack = Stack::read(&fs, "sddm").unwrap();
        assert!(stack.gnome.is_none());
        let unlock = stack.oo7.unwrap();
        assert_eq!(unlock.path.as_deref(), Some(config));
        assert_eq!(unlock.line, Some(4));
    }
}
