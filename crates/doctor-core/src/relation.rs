//! Dependency expressions of Debian control fields (`Depends`,
//! `Pre-Depends`, `Recommends`, `Suggests`, `Conflicts`, `Breaks`,
//! `Provides`), as described in deb-control(5).
//!
//! A field is a comma-separated list of groups; a group is a `|`-separated
//! list of alternatives; an alternative is a package name with an optional
//! `:qualifier` and an optional `(op version)` relation.

use crate::version::Version;

/// A version relation operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `<<`: strictly earlier.
    Earlier,
    /// `<=` (and the obsolete `<`): earlier or equal.
    EarlierOrEqual,
    /// `=`: exactly equal.
    Equal,
    /// `>=` (and the obsolete `>`): later or equal.
    LaterOrEqual,
    /// `>>`: strictly later.
    Later,
}

impl Op {
    fn parse(text: &str) -> Option<Op> {
        Some(match text {
            "<<" => Op::Earlier,
            "<=" | "<" => Op::EarlierOrEqual,
            "=" => Op::Equal,
            ">=" | ">" => Op::LaterOrEqual,
            ">>" => Op::Later,
            _ => return None,
        })
    }

    /// The operator as written in control files.
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Earlier => "<<",
            Op::EarlierOrEqual => "<=",
            Op::Equal => "=",
            Op::LaterOrEqual => ">=",
            Op::Later => ">>",
        }
    }
}

/// `(op version)` of an alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    /// The operator.
    pub op: Op,
    /// The version as written; it may be invalid, in which case no version
    /// fulfils the relation.
    pub version: String,
}

impl std::str::FromStr for Relation {
    type Err = String;

    /// Parses `op version`, such as `>= 1.2.0`, as written inside the
    /// parentheses of a dependency.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let split = text
            .find(|c: char| !matches!(c, '<' | '>' | '='))
            .unwrap_or(text.len());
        let op = Op::parse(&text[..split]).ok_or_else(|| format!("no operator in `{text}`"))?;
        let version = text[split..].trim();
        if version.is_empty() {
            return Err(format!("no version in `{text}`"));
        }
        Ok(Relation {
            op,
            version: version.to_owned(),
        })
    }
}

impl Relation {
    /// Whether `version` fulfils the relation.
    pub fn fulfilled_by(&self, version: &Version) -> bool {
        let Ok(wanted) = Version::parse(&self.version) else {
            return false;
        };
        let order = version.cmp(&wanted);
        match self.op {
            Op::Earlier => order.is_lt(),
            Op::EarlierOrEqual => order.is_le(),
            Op::Equal => order.is_eq(),
            Op::LaterOrEqual => order.is_ge(),
            Op::Later => order.is_gt(),
        }
    }
}

/// One alternative of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternative {
    /// Package name.
    pub name: String,
    /// The `:qualifier` after the name (`any`, `native` or an architecture).
    pub qualifier: Option<String>,
    /// The version relation.
    pub relation: Option<Relation>,
}

/// What one package offers to the alternatives it may satisfy: its name,
/// its version (unknown when invalid) and what it provides.
#[derive(Debug, Clone, Copy)]
pub struct Offer<'a> {
    /// Package name.
    pub name: &'a str,
    /// The version, when it is valid.
    pub version: Option<&'a Version>,
    /// The package's `Provides`, flattened.
    pub provides: &'a [Alternative],
}

impl Alternative {
    /// Whether a package satisfies the alternative: by its own name and
    /// version, or through a `Provides` of the name. An unversioned
    /// `Provides` fulfils only an unversioned alternative; `name (= v)`
    /// fulfils a versioned one when `v` does. The qualifier plays no part.
    pub fn satisfied_by(&self, offer: &Offer<'_>) -> bool {
        if offer.name == self.name {
            let fulfilled = match &self.relation {
                None => true,
                Some(relation) => offer.version.is_some_and(|v| relation.fulfilled_by(v)),
            };
            if fulfilled {
                return true;
            }
        }
        offer
            .provides
            .iter()
            .filter(|provided| provided.name == self.name)
            .any(|provided| match (&self.relation, &provided.relation) {
                (None, _) => true,
                (
                    Some(wanted),
                    Some(Relation {
                        op: Op::Equal,
                        version,
                    }),
                ) => Version::parse(version).is_ok_and(|version| wanted.fulfilled_by(&version)),
                (Some(_), _) => false,
            })
    }
}

impl std::fmt::Display for Alternative {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)?;
        if let Some(qualifier) = &self.qualifier {
            write!(f, ":{qualifier}")?;
        }
        if let Some(relation) = &self.relation {
            write!(f, " ({} {})", relation.op.as_str(), relation.version)?;
        }
        Ok(())
    }
}

/// A group of alternatives, any one of which is enough.
pub type Group = Vec<Alternative>;

/// Parses a dependency field. Alternatives that cannot be parsed are left
/// out, and so are groups left empty. Architecture restriction lists
/// (`[amd64]`) and build profiles (`<!nocheck>`), which only source
/// packages carry, are ignored.
pub fn parse(field: &str) -> Vec<Group> {
    field
        .split(',')
        .map(|group| group.split('|').filter_map(parse_alternative).collect())
        .filter(|group: &Group| !group.is_empty())
        .collect()
}

/// Parses a dependency field like [`parse`], keeping each alternative's
/// text as written in the field (trimmed), such as `libfoo (>= 1.2)`.
pub fn parse_written(field: &str) -> Vec<Vec<(Alternative, &str)>> {
    field
        .split(',')
        .map(|group| {
            group
                .split('|')
                .filter_map(|text| Some((parse_alternative(text)?, text.trim())))
                .collect()
        })
        .filter(|group: &Vec<_>| !group.is_empty())
        .collect()
}

/// Parses a field whose groups have a single alternative each, such as
/// `Provides`, into a flat list.
pub fn parse_flat(field: &str) -> Vec<Alternative> {
    parse(field).into_iter().flatten().collect()
}

fn parse_alternative(text: &str) -> Option<Alternative> {
    // Restrictions come last: `name (op version) [arch] <profile>`.
    let (head, relation) = match text.split_once('(') {
        Some((head, rest)) => {
            let (inner, _restrictions) = rest.split_once(')')?;
            (head.trim(), Some(inner.parse::<Relation>().ok()?))
        }
        None => (
            text.split(['[', '<']).next().unwrap_or_default().trim(),
            None,
        ),
    };
    let (name, qualifier) = match head.split_once(':') {
        Some((name, qualifier)) => (name, Some(qualifier.to_owned())),
        None => (head, None),
    };
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    Some(Alternative {
        name: name.to_owned(),
        qualifier,
        relation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alt(name: &str) -> Alternative {
        Alternative {
            name: name.into(),
            qualifier: None,
            relation: None,
        }
    }

    fn with(name: &str, op: Op, version: &str) -> Alternative {
        Alternative {
            relation: Some(Relation {
                op,
                version: version.into(),
            }),
            ..alt(name)
        }
    }

    #[test]
    fn parses_groups_alternatives_qualifiers_and_relations() {
        let groups = parse(
            "regolith-session-common (= 1.3.1-1-1regolith-resolute), dconf-gsettings-backend | gsettings-backend,\n python3:any (>=3.12~), foo(<<2), bar (>> 1) [amd64], baz <!nocheck>",
        );
        assert_eq!(
            groups,
            vec![
                vec![with(
                    "regolith-session-common",
                    Op::Equal,
                    "1.3.1-1-1regolith-resolute"
                )],
                vec![alt("dconf-gsettings-backend"), alt("gsettings-backend")],
                vec![Alternative {
                    qualifier: Some("any".into()),
                    ..with("python3", Op::LaterOrEqual, "3.12~")
                }],
                vec![with("foo", Op::Earlier, "2")],
                vec![with("bar", Op::Later, "1")],
                vec![alt("baz")],
            ]
        );
        assert_eq!(groups[2][0].to_string(), "python3:any (>= 3.12~)");
    }

    #[test]
    fn written_text_is_kept_per_alternative() {
        let field = "a (>=1.0) | b:any,\n c (<< 1:51) [amd64], d (>= ), , e";
        let groups = parse_written(field);
        let texts: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.iter().map(|(_, text)| *text).collect())
            .collect();
        assert_eq!(
            texts,
            vec![
                vec!["a (>=1.0)", "b:any"],
                vec!["c (<< 1:51) [amd64]"],
                vec!["e"]
            ]
        );
        let parsed: Vec<Vec<Alternative>> = groups
            .into_iter()
            .map(|g| g.into_iter().map(|(a, _)| a).collect())
            .collect();
        assert_eq!(parsed, parse(field));
    }

    #[test]
    fn each_operator_reads_back_and_judges_versions() {
        let v = |text: &str| Version::parse(text).unwrap();
        // (operator, written, fulfilled by 1.0, 2.0 and 3.0 against 2.0)
        for (op, text, wanted) in [
            (Op::Earlier, "<<", [true, false, false]),
            (Op::EarlierOrEqual, "<=", [true, true, false]),
            (Op::Equal, "=", [false, true, false]),
            (Op::LaterOrEqual, ">=", [false, true, true]),
            (Op::Later, ">>", [false, false, true]),
        ] {
            assert_eq!(op.as_str(), text);
            let relation = Relation {
                op,
                version: "2.0".into(),
            };
            let got = [v("1.0"), v("2.0"), v("3.0")].map(|version| relation.fulfilled_by(&version));
            assert_eq!(got, wanted, "{text}");
            assert_eq!(
                parse(&format!("p ({text} 2.0)"))[0][0].to_string(),
                format!("p ({text} 2.0)")
            );
        }
        assert_eq!(parse("p:native")[0][0].to_string(), "p:native");
        assert_eq!(parse("p")[0][0].to_string(), "p");
    }

    #[test]
    fn obsolete_operators_and_garbage() {
        assert_eq!(
            parse("a (< 1), b (> 2)")[0][0],
            with("a", Op::EarlierOrEqual, "1")
        );
        assert_eq!(
            parse("a (< 1), b (> 2)")[1][0],
            with("b", Op::LaterOrEqual, "2")
        );
        assert!(parse("a (>= ), b (=> 1), c (>= 1, , | ,").is_empty());
        assert!(parse("").is_empty());
    }

    #[test]
    fn satisfaction_by_name_and_by_provides() {
        let installed = Version::parse("1.0").unwrap();
        let plain = Offer {
            name: "foo",
            version: Some(&installed),
            provides: &[],
        };
        assert!(alt("foo").satisfied_by(&plain));
        assert!(with("foo", Op::LaterOrEqual, "1.0").satisfied_by(&plain));
        assert!(!with("foo", Op::Later, "1.0").satisfied_by(&plain));
        assert!(!with("foo", Op::LaterOrEqual, "not valid").satisfied_by(&plain));
        assert!(!alt("bar").satisfied_by(&plain));

        let unknown = Offer {
            version: None,
            ..plain
        };
        assert!(alt("foo").satisfied_by(&unknown));
        assert!(!with("foo", Op::EarlierOrEqual, "9").satisfied_by(&unknown));

        let provides = [alt("virt"), with("versioned", Op::Equal, "2.5")];
        let provider = Offer {
            name: "prov",
            version: Some(&installed),
            provides: &provides,
        };
        assert!(alt("virt").satisfied_by(&provider));
        assert!(!with("virt", Op::LaterOrEqual, "0").satisfied_by(&provider));
        assert!(alt("versioned").satisfied_by(&provider));
        assert!(with("versioned", Op::LaterOrEqual, "2.0").satisfied_by(&provider));
        assert!(!with("versioned", Op::LaterOrEqual, "3").satisfied_by(&provider));
    }
}
