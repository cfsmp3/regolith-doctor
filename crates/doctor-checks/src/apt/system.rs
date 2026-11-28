//! Which family a system belongs to and which codename Regolith entries
//! should name on it, from `os-release`.

use doctor_core::os_release::{self, OsRelease};
use doctor_core::{CheckError, Context};

/// What the APT checks need to know about the inspected system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct System {
    /// The `os-release` file that was read, as a path inside the root.
    pub path: &'static str,
    /// `ubuntu` or `debian`.
    pub family: &'static str,
    /// The codename Regolith entries should name, when it can be told.
    pub expected: Option<String>,
    /// Set on a derivative (any other `ID` whose `ID_LIKE` names `ubuntu`
    /// or `debian`): its own `VERSION_CODENAME`.
    pub derivative: Option<Derivative>,
}

/// Facts about a derivative distribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derivative {
    /// The derivative's own `VERSION_CODENAME`.
    pub own_codename: Option<String>,
}

impl System {
    /// Works out family and expected codename:
    ///
    /// - `ID=ubuntu`: `VERSION_CODENAME`, else `UBUNTU_CODENAME`.
    /// - `ID=debian`: `testing` when `VERSION_ID` is absent (testing and
    ///   sid), else `VERSION_CODENAME`.
    /// - a derivative: family `ubuntu` when `ID_LIKE` names it, else
    ///   `debian`; codename `UBUNTU_CODENAME`, else `DEBIAN_CODENAME`.
    ///
    /// `None` for any other system. Empty values count as absent.
    pub fn from_os_release(osr: &OsRelease) -> Option<System> {
        let owned = |key: &str| osr.non_empty(key).map(str::to_owned);
        let id = osr.id();
        let (family, expected, derivative) = match id.as_str() {
            "ubuntu" => (
                "ubuntu",
                owned("VERSION_CODENAME").or_else(|| owned("UBUNTU_CODENAME")),
                None,
            ),
            "debian" => {
                let expected = if osr.non_empty("VERSION_ID").is_none() {
                    Some("testing".to_owned())
                } else {
                    owned("VERSION_CODENAME")
                };
                ("debian", expected, None)
            }
            _ => {
                let like = osr.id_like();
                let family = if like.iter().any(|l| l == "ubuntu") {
                    "ubuntu"
                } else if like.iter().any(|l| l == "debian") {
                    "debian"
                } else {
                    return None;
                };
                (
                    family,
                    owned("UBUNTU_CODENAME").or_else(|| owned("DEBIAN_CODENAME")),
                    Some(Derivative {
                        own_codename: owned("VERSION_CODENAME"),
                    }),
                )
            }
        };
        Some(System {
            path: osr.path,
            family,
            expected,
            derivative,
        })
    }

    /// Reads `os-release` under the root. `None` when there is none or the
    /// system is neither Ubuntu, Debian nor derived from them.
    pub fn read(cx: &Context) -> Result<Option<System>, CheckError> {
        Ok(os_release::read(&cx.fs)?
            .as_ref()
            .and_then(System::from_os_release))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(text: &str) -> Option<System> {
        System::from_os_release(&OsRelease {
            path: os_release::PATHS[0],
            fields: os_release::parse(text),
        })
    }

    #[test]
    fn ubuntu_uses_version_codename_then_ubuntu_codename() {
        let s = system("ID=ubuntu\nVERSION_CODENAME=noble\nUBUNTU_CODENAME=jammy\n").unwrap();
        assert_eq!((s.family, s.expected.as_deref()), ("ubuntu", Some("noble")));
        let s = system("ID=ubuntu\nUBUNTU_CODENAME=jammy\n").unwrap();
        assert_eq!(s.expected.as_deref(), Some("jammy"));
        assert!(s.derivative.is_none());
    }

    #[test]
    fn debian_without_version_id_expects_testing() {
        let s = system("ID=debian\nVERSION_ID=\"13\"\nVERSION_CODENAME=trixie\n").unwrap();
        assert_eq!(
            (s.family, s.expected.as_deref()),
            ("debian", Some("trixie"))
        );
        let s = system("ID=debian\nVERSION_CODENAME=forky\n").unwrap();
        assert_eq!(s.expected.as_deref(), Some("testing"));
    }

    #[test]
    fn derivatives_use_their_base() {
        let s = system(
            "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_CODENAME=xia\nUBUNTU_CODENAME=noble\n",
        )
        .unwrap();
        assert_eq!((s.family, s.expected.as_deref()), ("ubuntu", Some("noble")));
        assert_eq!(s.derivative.unwrap().own_codename.as_deref(), Some("xia"));
        let s =
            system("ID=lmde\nID_LIKE=debian\nVERSION_CODENAME=faye\nDEBIAN_CODENAME=bookworm\n")
                .unwrap();
        assert_eq!(
            (s.family, s.expected.as_deref()),
            ("debian", Some("bookworm"))
        );
        let s = system("ID=pop\nID_LIKE=\"ubuntu debian\"\nVERSION_CODENAME=noble\n").unwrap();
        assert_eq!(s.expected, None);
    }

    #[test]
    fn unrelated_systems_are_none() {
        assert!(system("ID=arch\n").is_none());
        assert!(system("ID=fedora\nID_LIKE=\"rhel centos\"\n").is_none());
        assert!(system("").is_none());
    }
}
