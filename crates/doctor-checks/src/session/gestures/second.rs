//! Other gesture handlers started alongside the session's own swipes.

use doctor_core::session::{join, read_passwd};
use doctor_core::{CheckError, Evidence, FileKind, Finding, RootFs, Session, Severity};

use super::model::Gestures;
use super::{Check, report};
use crate::power::swayidle::{account, groups};
use crate::session::duplicate_autostart::{Mechanism, gesture_starts};
use crate::session::launcher_pages::PACKAGED_SYSTEM_DIRS;
use crate::session::names;
use crate::session::services::units::SYSTEM_DIR;

const TOUCHEGG: &str = "touchegg.service";

fn touchegg_links(fs: &RootFs) -> Result<(bool, Vec<Evidence>), CheckError> {
    let mut packaged = false;
    for dir in PACKAGED_SYSTEM_DIRS {
        if fs.kind(join(dir, TOUCHEGG))? == FileKind::File {
            packaged = true;
            break;
        }
    }
    let mut links = Vec::new();
    for dir in fs.read_dir(SYSTEM_DIR)? {
        if dir.ends_with(".wants") {
            let path = join(&join(SYSTEM_DIR, &dir), TOUCHEGG);
            if fs.is_link(&path)? {
                links.push(Evidence::file(path).with_note("Enabled touchegg system service"));
            }
        }
    }
    Ok((packaged, links))
}

fn input_membership(fs: &RootFs, home: Option<&str>) -> Result<Option<bool>, CheckError> {
    let Some(home) = home else {
        return Ok(None);
    };
    let Some(uid) = fs.owner_uid(home)? else {
        return Ok(None);
    };
    let Some(user) = read_passwd(fs)?
        .into_iter()
        .find(|user| user.uid == Some(uid))
    else {
        return Ok(None);
    };
    let Some(group) = fs.read_to_string("/etc/group")? else {
        return Ok(None);
    };
    let Some(account) = account(fs, &user.name)? else {
        return Ok(None);
    };
    Ok(Some(groups(&group).any(|(name, gid, members)| {
        name == "input"
            && (account.gids.first() == Some(&gid)
                || members.split(',').any(|member| member == user.name))
    })))
}

pub(super) fn run(model: &Gestures) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for session in &model.world.models {
        let tag = session.spec.session;
        let Some(config) = model.config(tag) else {
            continue;
        };
        let active = match tag {
            Session::I3 => model.i3_handler_active(),
            Session::Sway => model.sway_partial_loaded,
            Session::Gnome => false,
        };
        if !active {
            continue;
        }
        let inputs = &model.world.inputs;
        let fs = &inputs.fs;
        for (program, mut starters) in gesture_starts(&model.world, session, config)? {
            let mut daemon = Vec::new();
            if program == "touchegg" {
                if tag != Session::I3 {
                    continue;
                }
                starters.retain(|(mechanism, _)| *mechanism != Mechanism::Unit);
                if starters.is_empty() {
                    continue;
                }
                let (packaged, links) = touchegg_links(fs)?;
                if packaged && links.is_empty() {
                    continue;
                }
                daemon = links;
            }
            let session_name = names(&[tag]);
            let (kind, severity, message) = if program == "libinput-gestures"
                && input_membership(fs, inputs.home.as_deref())? == Some(false)
            {
                (
                    "not-in-input-group",
                    Severity::Info,
                    format!(
                        "{program} starts in the {session_name} session but the home owner is outside the input group and cannot read the touchpad"
                    ),
                )
            } else {
                (
                    "second-handler",
                    Severity::Warning,
                    format!(
                        "{program} starts alongside Regolith's swipe handler in the {session_name} session, so a swipe can fire twice"
                    ),
                )
            };
            findings.push(report(
                Check::Second.id(),
                severity,
                &[tag],
                kind,
                message,
                starters
                    .into_iter()
                    .map(|(_, evidence)| evidence)
                    .chain(daemon),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn finds_the_packaged_daemon_and_its_enablement_separately() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let unit = "/lib/systemd/system/touchegg.service";
        let wants = "/etc/systemd/system/graphical.target.wants/touchegg.service";
        assert_eq!(touchegg_links(&fs).unwrap(), (false, vec![]));
        tree.file(
            "/etc/systemd/system/touchegg.service",
            "[Service]\nExecStart=/usr/bin/touchegg\n",
        );
        tree.file(wants, "# a regular file does not enable the daemon\n");
        assert_eq!(touchegg_links(&fs).unwrap(), (false, vec![]));
        tree.file(unit, "[Service]\n");
        assert_eq!(touchegg_links(&fs).unwrap(), (true, vec![]));
        std::fs::remove_file(tree.path(wants)).unwrap();
        tree.link(wants, unit);
        let (packaged, links) = touchegg_links(&fs).unwrap();
        assert!(packaged);
        assert_eq!(links[0].path.as_deref(), Some(wants));
    }

    #[test]
    fn identifies_the_home_owner_in_primary_and_supplementary_groups() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let home = "/srv/touchpad-user";
        assert_eq!(input_membership(&fs, None).unwrap(), None);
        assert_eq!(input_membership(&fs, Some(home)).unwrap(), None);
        tree.file(&format!("{home}/marker"), "");
        let uid = fs.owner_uid(home).unwrap().unwrap();
        let judge = || input_membership(&fs, Some(home)).unwrap();
        tree.file(
            "/etc/group",
            "short:x\ninput:x:not-a-number:desktop\ninput:x:181:desktop\n",
        );
        assert_eq!(judge(), None);
        tree.file(
            "/etc/passwd",
            format!("desktop:x:{uid}:181::/srv/touchpad-user:/bin/sh\n"),
        );
        assert_eq!(judge(), Some(true));
        tree.file(
            "/etc/passwd",
            format!("desktop:x:{uid}:182::/srv/touchpad-user:/bin/sh\n"),
        );
        assert_eq!(judge(), Some(true));
        tree.file(
            "/etc/group",
            "short:x\ninput:x:not-a-number:desktop\ninput:x:181:another\n",
        );
        assert_eq!(judge(), Some(false));
        tree.file("/etc/group", "graphics:x:182:desktop\n");
        assert_eq!(judge(), Some(false));
        tree.file(
            "/etc/passwd",
            format!("desktop:x:{uid}:invalid::/srv/touchpad-user:/bin/sh\n"),
        );
        assert_eq!(judge(), None);

        let no_group = TempTree::new();
        no_group.file(&format!("{home}/marker"), "").file(
            "/etc/passwd",
            format!("desktop:x:{uid}:181::/srv/touchpad-user:/bin/sh\n"),
        );
        assert_eq!(
            input_membership(&RootFs::new(no_group.root()).unwrap(), Some(home)).unwrap(),
            None
        );
    }
}
