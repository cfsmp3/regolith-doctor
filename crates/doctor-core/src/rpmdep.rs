//! rpm dependencies judged against the installed packages, the way dnf
//! (through libsolv) judges them in `dnf check`, without running either.
//!
//! - **Versions:** an entry `name op [epoch:]version[-release]` is met by
//!   a provide of the same name whose version range intersects it
//!   ([`intersects`]): epochs compare as numbers (none is 0), then the
//!   version and the release with [`vercmp`]. When the versions are equal
//!   and only one side has a release, the side without one must include
//!   equality. An entry or a provide without a version meets every version
//!   of its name.
//! - **Rich dependencies** (`(a or b)`, `(a if b else c)`, `(a with b)` …)
//!   are parsed into an [`Expr`]. `with` and `without` are judged on one
//!   package at a time.
//! - **Paths:** an entry that starts with `/` is met by a provide of
//!   exactly that text, or by a path an installed package lists in file
//!   state normal (a file, a directory or a `%ghost` entry alike), both
//!   paths compared after [`Resolver::canonical`]. A path that ends in `/`
//!   meets nothing.

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;

use crate::rootfs::{FileKind, RootFs};
use crate::rpmdb::{Dependency, RpmFile, RpmPackage, SENSE_EQ, SENSE_GREATER, SENSE_LESS, vercmp};

/// The comparison bits of `RPMSENSE_*` flags.
const SENSE: u32 = SENSE_LESS | SENSE_GREATER | SENSE_EQ;

/// An `[epoch:]version[-release]` text, split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evr<'a> {
    /// The epoch; 0 when there is none.
    pub epoch: u64,
    /// The version.
    pub version: &'a str,
    /// The release, when there is one.
    pub release: Option<&'a str>,
}

impl<'a> Evr<'a> {
    /// Splits a version text: the epoch is the digits before a `:`, the
    /// release what follows the last `-`.
    pub fn parse(text: &'a str) -> Evr<'a> {
        let (epoch, rest) = match text.split_once(':') {
            Some((epoch, rest))
                if !epoch.is_empty() && epoch.bytes().all(|c| c.is_ascii_digit()) =>
            {
                (epoch.parse().unwrap_or(u64::MAX), rest)
            }
            _ => (0, text),
        };
        let (version, release) = match rest.rsplit_once('-') {
            Some((version, release)) => (version, Some(release).filter(|r| !r.is_empty())),
            None => (rest, None),
        };
        Evr {
            epoch,
            version,
            release,
        }
    }
}

/// How a provided version compares with a wanted one, as libsolv compares
/// them for matching: -1, 0 or 1, or -2 (2) when epoch and version are
/// equal and only the wanted (provided) one has a release.
fn compare(provided: &Evr<'_>, wanted: &Evr<'_>) -> i8 {
    let order = provided
        .epoch
        .cmp(&wanted.epoch)
        .then_with(|| vercmp(provided.version, wanted.version));
    let order = match (order, provided.release, wanted.release) {
        (Ordering::Equal, Some(a), Some(b)) => vercmp(a, b),
        (Ordering::Equal, None, Some(_)) => return -2,
        (Ordering::Equal, Some(_), None) => return 2,
        (order, _, _) => order,
    };
    match order {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

/// Whether a provide `name <provide_flags> <provide_version>` meets an
/// entry `name <flags> <version>` of the same name: whether the two
/// version ranges intersect. Either side without a version or a
/// comparison takes in every version.
pub fn intersects(provide_flags: u32, provide_version: &str, flags: u32, version: &str) -> bool {
    let (p, r) = (provide_flags & SENSE, flags & SENSE);
    if p == 0 || r == 0 || provide_version.is_empty() || version.is_empty() {
        return true;
    }
    if p == SENSE || r == SENSE || p & r & (SENSE_LESS | SENSE_GREATER) != 0 {
        return true;
    }
    match compare(&Evr::parse(provide_version), &Evr::parse(version)) {
        -2 => p & SENSE_EQ != 0,
        -1 => r & SENSE_LESS != 0 || p & SENSE_GREATER != 0,
        0 => p & r & SENSE_EQ != 0,
        1 => r & SENSE_GREATER != 0 || p & SENSE_LESS != 0,
        _ => r & SENSE_EQ != 0,
    }
}

/// One plain dependency: a name or path, with an optional version bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Atom {
    /// The name or path.
    pub name: String,
    /// The comparison bits (`RPMSENSE_LESS` …); 0 without a version.
    pub flags: u32,
    /// The version; empty without one.
    pub version: String,
}

/// A dependency: a plain one, or a rich expression of plain ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// A name or path with an optional version bound.
    Atom(Atom),
    /// `(a and b)`: both.
    And(Box<Expr>, Box<Expr>),
    /// `(a or b)`: at least one.
    Or(Box<Expr>, Box<Expr>),
    /// `(a with b)`: one package that meets both.
    With(Box<Expr>, Box<Expr>),
    /// `(a without b)`: one package that meets a and not b.
    Without(Box<Expr>, Box<Expr>),
    /// `(a if b [else c])`: a when b holds, otherwise c (or nothing).
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    /// `(a unless b [else c])`: a when b does not hold, otherwise c (or
    /// nothing).
    Unless(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
}

impl Expr {
    /// The expression of a dependency entry: its rich expression when it
    /// is one that parses, otherwise the entry itself.
    pub fn of(dependency: &Dependency) -> Expr {
        if dependency.is_rich() {
            if let Some(expr) = parse_rich(&dependency.name) {
                return expr;
            }
        }
        Expr::Atom(Atom {
            name: dependency.name.clone(),
            flags: dependency.flags & SENSE,
            version: dependency.version.clone(),
        })
    }

    /// Every plain dependency in it, left to right.
    pub fn atoms(&self) -> Vec<&Atom> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect<'e>(&'e self, out: &mut Vec<&'e Atom>) {
        match self {
            Expr::Atom(atom) => out.push(atom),
            Expr::And(a, b) | Expr::Or(a, b) | Expr::With(a, b) | Expr::Without(a, b) => {
                a.collect(out);
                b.collect(out);
            }
            Expr::If(a, b, c) | Expr::Unless(a, b, c) => {
                a.collect(out);
                b.collect(out);
                if let Some(c) = c {
                    c.collect(out);
                }
            }
        }
    }
}

/// Parses a rich dependency such as `(a >= 2 or (b with c))`; `None`
/// when the text is not one.
pub fn parse_rich(text: &str) -> Option<Expr> {
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
    };
    parser.blanks();
    let expr = parser.group()?;
    parser.blanks();
    (parser.at == parser.text.len()).then_some(expr)
}

/// A reader of rpm's rich dependency syntax.
struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn blanks(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    /// `( operand { operator operand } )`.
    fn group(&mut self) -> Option<Expr> {
        if self.peek()? != b'(' {
            return None;
        }
        self.at += 1;
        let mut expr = self.operand()?;
        loop {
            self.blanks();
            if self.peek()? == b')' {
                self.at += 1;
                return Some(expr);
            }
            let operator = self.word()?;
            let right = Box::new(self.operand()?);
            let left = Box::new(expr);
            expr = match operator.as_str() {
                "and" => Expr::And(left, right),
                "or" => Expr::Or(left, right),
                "with" => Expr::With(left, right),
                "without" => Expr::Without(left, right),
                "if" => Expr::If(left, right, None),
                "unless" => Expr::Unless(left, right, None),
                "else" => match *left {
                    Expr::If(a, b, None) => Expr::If(a, b, Some(right)),
                    Expr::Unless(a, b, None) => Expr::Unless(a, b, Some(right)),
                    _ => return None,
                },
                _ => return None,
            };
        }
    }

    /// A nested group, or a name with an optional comparison and version.
    fn operand(&mut self) -> Option<Expr> {
        self.blanks();
        if self.peek()? == b'(' {
            return self.group();
        }
        let name = self.word()?;
        let after_name = self.at;
        self.blanks();
        let Some(flags) = self.comparison() else {
            self.at = after_name;
            return Some(Expr::Atom(Atom {
                name,
                flags: 0,
                version: String::new(),
            }));
        };
        self.blanks();
        let version = self.word()?;
        Some(Expr::Atom(Atom {
            name,
            flags,
            version,
        }))
    }

    /// A name, version or operator: up to a blank, or up to a `)` that
    /// closes no `(` of the word itself (as in `libc.so.6()(64bit)`).
    fn word(&mut self) -> Option<String> {
        let start = self.at;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            if c.is_ascii_whitespace() {
                break;
            }
            if c == b'(' {
                depth += 1;
            } else if c == b')' {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            self.at += 1;
        }
        (self.at > start).then(|| String::from_utf8_lossy(&self.text[start..self.at]).into_owned())
    }

    /// A comparison operator, as its `RPMSENSE_*` bits.
    fn comparison(&mut self) -> Option<u32> {
        let start = self.at;
        let mut end = start;
        while self
            .text
            .get(end)
            .is_some_and(|c| matches!(c, b'<' | b'>' | b'='))
        {
            end += 1;
        }
        let flags = match &self.text[start..end] {
            b"<" => SENSE_LESS,
            b"<=" | b"=<" => SENSE_LESS | SENSE_EQ,
            b"=" | b"==" => SENSE_EQ,
            b">=" | b"=>" => SENSE_GREATER | SENSE_EQ,
            b">" => SENSE_GREATER,
            _ => return None,
        };
        self.at = end;
        Some(flags)
    }
}

/// Paths as dnf compares them under a root.
///
/// Only the directory part, up to the last `/`, is resolved. First
/// lexically: empty and `.` components are dropped, and `..` takes the
/// component before it away (none above `/`), whatever that component is
/// on disk. Then the longest leading run of what is left that resolves,
/// following symbolic links inside the root as [`RootFs`] does, to an
/// existing directory is replaced by that directory's real path; the
/// rest (a missing name, a dangling link, a link loop, anything below a
/// file) is kept as written. The last component is kept as written.
pub struct Resolver<'a> {
    fs: &'a RootFs,
    /// Each directory prefix looked up, with its real path when it is a
    /// directory.
    dirs: RefCell<HashMap<String, Option<String>>>,
}

impl<'a> Resolver<'a> {
    /// A resolver for paths under this root.
    pub fn new(fs: &'a RootFs) -> Self {
        Resolver {
            fs,
            dirs: RefCell::new(HashMap::new()),
        }
    }

    /// The path as dnf compares it.
    pub fn canonical(&self, path: &str) -> String {
        let (dir, last) = path.rsplit_once('/').unwrap_or(("", path));
        let mut parts: Vec<&str> = Vec::new();
        for part in dir.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        let mut out = self.physical(&parts);
        if !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(last);
        out
    }

    /// The real path of the longest leading run of `parts` that is a
    /// directory, followed by the other parts as written.
    fn physical(&self, parts: &[&str]) -> String {
        let mut real = String::from("/");
        let mut used = 0;
        let mut prefix = String::new();
        for (i, part) in parts.iter().enumerate() {
            prefix.push('/');
            prefix.push_str(part);
            match self.directory(&prefix) {
                Some(dir) => {
                    real = dir;
                    used = i + 1;
                }
                None => break,
            }
        }
        for part in &parts[used..] {
            if !real.ends_with('/') {
                real.push('/');
            }
            real.push_str(part);
        }
        real
    }

    /// The real path of a directory prefix; `None` when it is not a
    /// directory or cannot be looked up (a link loop, too many links).
    fn directory(&self, prefix: &str) -> Option<String> {
        if let Some(known) = self.dirs.borrow().get(prefix) {
            return known.clone();
        }
        let real = match self.fs.stat(prefix) {
            Ok(Some(stat)) if stat.kind == FileKind::Dir => self
                .fs
                .canonical(prefix)
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned()),
            _ => None,
        };
        self.dirs
            .borrow_mut()
            .insert(prefix.to_owned(), real.clone());
        real
    }
}

/// The installed packages, indexed for matching dependencies against
/// them. Packages are known by their position in the slice given.
pub struct DepSet<'a> {
    packages: &'a [RpmPackage],
    files: &'a [Vec<RpmFile>],
    /// Every provide, by name, with its package.
    provides: HashMap<&'a str, Vec<(usize, &'a Dependency)>>,
    /// The packages of each name.
    names: HashMap<&'a str, Vec<usize>>,
    /// The packages that list each path in file state normal, by the
    /// path's canonical form; built at the first path lookup.
    paths: OnceCell<HashMap<String, Vec<usize>>>,
    resolver: Resolver<'a>,
}

impl<'a> DepSet<'a> {
    /// The set of `packages`, with what rpm recorded of each one's files
    /// at the same position in `files` (none for a missing position).
    pub fn new(fs: &'a RootFs, packages: &'a [RpmPackage], files: &'a [Vec<RpmFile>]) -> Self {
        let mut provides: HashMap<&str, Vec<(usize, &Dependency)>> = HashMap::new();
        let mut names: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, package) in packages.iter().enumerate() {
            names.entry(package.name.as_str()).or_default().push(i);
            for provide in &package.dependencies.provides {
                provides
                    .entry(provide.name.as_str())
                    .or_default()
                    .push((i, provide));
            }
        }
        DepSet {
            packages,
            files,
            provides,
            names,
            paths: OnceCell::new(),
            resolver: Resolver::new(fs),
        }
    }

    /// The packages, as given.
    pub fn packages(&self) -> &'a [RpmPackage] {
        self.packages
    }

    fn paths(&self) -> &HashMap<String, Vec<usize>> {
        self.paths.get_or_init(|| {
            let mut paths: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, files) in self.files.iter().enumerate() {
                for file in files.iter().filter(|f| f.state == 0) {
                    let owners = paths
                        .entry(self.resolver.canonical(&file.path))
                        .or_default();
                    if owners.last() != Some(&i) {
                        owners.push(i);
                    }
                }
            }
            paths
        })
    }

    /// The packages that meet a plain dependency, in order: those with a
    /// matching provide, and for a path those that list it.
    pub fn providers(&self, atom: &Atom) -> Vec<usize> {
        let path = atom.name.starts_with('/');
        if path && atom.name.ends_with('/') {
            return Vec::new();
        }
        let mut out: Vec<usize> = self
            .provides
            .get(atom.name.as_str())
            .into_iter()
            .flatten()
            .filter(|(_, p)| intersects(p.flags, &p.version, atom.flags, &atom.version))
            .map(|&(i, _)| i)
            .collect();
        if path {
            if let Some(owners) = self.paths().get(&self.resolver.canonical(&atom.name)) {
                out.extend(owners);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The packages whose own name and version a plain dependency
    /// matches, as an `Obsoletes` entry matches; other provides do not
    /// count.
    pub fn named(&self, atom: &Atom) -> Vec<usize> {
        self.names
            .get(atom.name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| intersects(SENSE_EQ, &self.packages[i].evr(), atom.flags, &atom.version))
            .collect()
    }

    /// Whether some installed package meets a requirement, the requiring
    /// package itself included.
    pub fn requirement_met(&self, requirement: &Dependency) -> bool {
        let provides = |atom: &Atom| self.providers(atom);
        let judge = Judge {
            meets: &provides,
            excluded: None,
            otherwise: true,
        };
        self.holds(&Expr::of(requirement), &judge)
    }

    /// The other installed packages a `Conflicts` entry of the package at
    /// `declaring` matches, in order. A rich conflict that holds over the
    /// other packages matches each of them that meets any of its plain
    /// dependencies.
    pub fn conflicting(&self, declaring: usize, conflict: &Dependency) -> Vec<usize> {
        let provides = |atom: &Atom| self.providers(atom);
        self.matched(&Expr::of(conflict), &provides, declaring)
    }

    /// The other installed packages an `Obsoletes` entry of the package at
    /// `declaring` matches by name and version, in order.
    pub fn obsoleted(&self, declaring: usize, obsolete: &Dependency) -> Vec<usize> {
        let named = |atom: &Atom| self.named(atom);
        self.matched(&Expr::of(obsolete), &named, declaring)
    }

    fn matched(
        &self,
        expr: &Expr,
        meets: &dyn Fn(&Atom) -> Vec<usize>,
        declaring: usize,
    ) -> Vec<usize> {
        let judge = Judge {
            meets,
            excluded: Some(declaring),
            otherwise: false,
        };
        let atoms = match expr {
            Expr::Atom(atom) => vec![atom],
            rich if self.holds(rich, &judge) => rich.atoms(),
            _ => return Vec::new(),
        };
        let mut out: Vec<usize> = atoms
            .into_iter()
            .flat_map(meets)
            .filter(|&i| i != declaring)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether an expression holds over the installed packages the judge
    /// lets take part.
    fn holds(&self, expr: &Expr, judge: &Judge<'_>) -> bool {
        let holds = |e: &Expr| self.holds(e, judge);
        let branch = |c: &Option<Box<Expr>>| c.as_ref().map_or(judge.otherwise, |c| holds(c));
        match expr {
            Expr::Atom(atom) => (judge.meets)(atom)
                .into_iter()
                .any(|i| Some(i) != judge.excluded),
            Expr::And(a, b) => holds(a) && holds(b),
            Expr::Or(a, b) => holds(a) || holds(b),
            Expr::If(a, b, c) => {
                if holds(b) {
                    holds(a)
                } else {
                    branch(c)
                }
            }
            Expr::Unless(a, b, c) => {
                if !holds(b) {
                    holds(a)
                } else {
                    branch(c)
                }
            }
            Expr::With(..) | Expr::Without(..) => {
                // A package that meets it meets one of its plain
                // dependencies.
                let mut candidates: Vec<usize> = expr
                    .atoms()
                    .into_iter()
                    .flat_map(|atom| (judge.meets)(atom))
                    .collect();
                candidates.sort_unstable();
                candidates.dedup();
                candidates
                    .into_iter()
                    .filter(|&i| Some(i) != judge.excluded)
                    .any(|i| self.package_meets(expr, judge, i))
            }
        }
    }

    /// Whether the one package at `index` meets an expression.
    fn package_meets(&self, expr: &Expr, judge: &Judge<'_>, index: usize) -> bool {
        let one = |e: &Expr| self.package_meets(e, judge, index);
        let branch = |c: &Option<Box<Expr>>| c.as_ref().map_or(judge.otherwise, |c| one(c));
        match expr {
            Expr::Atom(atom) => (judge.meets)(atom).binary_search(&index).is_ok(),
            Expr::And(a, b) | Expr::With(a, b) => one(a) && one(b),
            Expr::Or(a, b) => one(a) || one(b),
            Expr::Without(a, b) => one(a) && !one(b),
            Expr::If(a, b, c) => {
                if one(b) {
                    one(a)
                } else {
                    branch(c)
                }
            }
            Expr::Unless(a, b, c) => {
                if !one(b) {
                    one(a)
                } else {
                    branch(c)
                }
            }
        }
    }
}

/// How an expression is judged.
struct Judge<'j> {
    /// The packages that meet a plain dependency, in order.
    meets: &'j dyn Fn(&Atom) -> Vec<usize>,
    /// The package that takes no part: the declaring one of a conflict or
    /// an obsolete.
    excluded: Option<usize>,
    /// What an `if` or `unless` without `else` gives when its condition
    /// does not call for its left side: true for a requirement (nothing is
    /// needed then), false for a conflict or an obsolete (nothing is
    /// matched then).
    otherwise: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpmdb::Dependencies;
    use crate::testutil::TempTree;

    const LT: u32 = SENSE_LESS;
    const LE: u32 = SENSE_LESS | SENSE_EQ;
    const EQ: u32 = SENSE_EQ;
    const GE: u32 = SENSE_GREATER | SENSE_EQ;
    const GT: u32 = SENSE_GREATER;

    #[test]
    fn versions_split_into_epoch_version_and_release() {
        let evr = Evr::parse("2:3.0-5.fc44");
        assert_eq!(
            (evr.epoch, evr.version, evr.release),
            (2, "3.0", Some("5.fc44"))
        );
        let evr = Evr::parse("3.0");
        assert_eq!((evr.epoch, evr.version, evr.release), (0, "3.0", None));
        let evr = Evr::parse("x:1-2");
        assert_eq!((evr.epoch, evr.version, evr.release), (0, "x:1", Some("2")));
    }

    #[test]
    fn version_ranges_intersect_as_libsolv_decides() {
        // A missing epoch is 0.
        assert!(intersects(EQ, "1:2.0-1", GE, "3.0"));
        assert!(!intersects(EQ, "5.0-1", GE, "1:1.0"));
        // A provide without a release meets a bound with one when it
        // includes equality.
        for flags in [GE, GT, LT] {
            assert!(intersects(EQ, "3.0", flags, "3.0-5"), "{flags}");
        }
        assert!(!intersects(GT, "3.0", LT, "3.0-5"));
        // A bound without a release is met at its version only when it
        // includes equality.
        assert!(intersects(EQ, "2.0-7", EQ, "2.0"));
        assert!(intersects(EQ, "2.0-7", LT, "2.0-8"));
        assert!(!intersects(EQ, "2.0-7", GT, "2.0"));
        assert!(intersects(EQ, "2.0-7", GE, "2.0"));
        // Tilde and caret.
        assert!(intersects(EQ, "2.0~rc1-1", LT, "2.0"));
        assert!(intersects(EQ, "2.0^git1-1", GT, "2.0"));
        assert!(intersects(EQ, "2.0^git1-1", LT, "2.0.1"));
        // No version on either side: every version.
        assert!(intersects(0, "", LE, "3"));
        assert!(intersects(EQ, "1-1", 0, ""));
        assert!(!intersects(EQ, "4-1", LE, "3"));
        // Ranges in the same direction always meet.
        assert!(intersects(LT, "1", LT, "9"));
    }

    fn atom(name: &str, flags: u32, version: &str) -> Expr {
        Expr::Atom(Atom {
            name: name.into(),
            flags,
            version: version.into(),
        })
    }

    #[test]
    fn rich_dependencies_parse() {
        let b = Box::new;
        assert_eq!(
            parse_rich("(a >= 1:2-3 or (b with c))"),
            Some(Expr::Or(
                b(atom("a", GE, "1:2-3")),
                b(Expr::With(b(atom("b", 0, "")), b(atom("c", 0, ""))))
            ))
        );
        assert_eq!(
            parse_rich("(x if y else z)"),
            Some(Expr::If(
                b(atom("x", 0, "")),
                b(atom("y", 0, "")),
                Some(b(atom("z", 0, "")))
            ))
        );
        assert_eq!(
            parse_rich("(libc.so.6()(64bit) and p < 2)"),
            Some(Expr::And(
                b(atom("libc.so.6()(64bit)", 0, "")),
                b(atom("p", LT, "2"))
            ))
        );
        let chain = parse_rich("(a with b with c)").unwrap();
        assert_eq!(chain.atoms().len(), 3);
        assert_eq!(parse_rich("(a or"), None);
        assert_eq!(parse_rich("(a xor b)"), None);
        assert_eq!(parse_rich("plain"), None);
        assert_eq!(parse_rich("(a) trailing"), None);
    }

    #[test]
    fn paths_resolve_lexically_then_through_links() {
        let tree = TempTree::new();
        tree.dir("/usr/bin")
            .dir("/usr/share/real/sub")
            .file("/usr/bin/file", "")
            .link("/bin", "usr/bin")
            .link("/usr/sbin", "bin")
            .link("/usr/share/abs", "/usr/share/real/sub")
            .link("/usr/share/alias", "/usr/share/real/missing")
            .link("/usr/bin/loop", "loop")
            .link("/usr/bin/dangling", "/nowhere");
        let fs = RootFs::new(tree.root()).unwrap();
        let r = Resolver::new(&fs);
        assert_eq!(r.canonical("/bin/x"), "/usr/bin/x");
        assert_eq!(r.canonical("/usr/sbin/x"), "/usr/bin/x");
        assert_eq!(r.canonical("//usr/./bin//x"), "/usr/bin/x");
        assert_eq!(r.canonical("/../usr/bin/x"), "/usr/bin/x");
        assert_eq!(r.canonical("/usr/share/abs/x"), "/usr/share/real/sub/x");
        // `..` is lexical, even after a link.
        assert_eq!(r.canonical("/usr/share/abs/../x"), "/usr/share/x");
        assert_eq!(r.canonical("/usr/bin/file/../x"), "/usr/bin/x");
        // What does not resolve to a directory is kept as written.
        assert_eq!(r.canonical("/usr/share/alias/x"), "/usr/share/alias/x");
        assert_eq!(r.canonical("/usr/bin/loop/x"), "/usr/bin/loop/x");
        assert_eq!(r.canonical("/usr/bin/dangling/x"), "/usr/bin/dangling/x");
        assert_eq!(r.canonical("/usr/bin/file/x"), "/usr/bin/file/x");
        assert_eq!(r.canonical("/bin/missing/x"), "/usr/bin/missing/x");
        // The last component is never resolved.
        assert_eq!(r.canonical("/bin"), "/bin");
        assert_eq!(r.canonical("/usr/bin/"), "/usr/bin/");
    }

    fn dependency(name: &str, flags: u32, version: &str) -> Dependency {
        Dependency {
            name: name.into(),
            flags,
            version: version.into(),
        }
    }

    fn package(name: &str, evr: &str, provides: &[Dependency]) -> RpmPackage {
        let parsed = Evr::parse(evr);
        let mut all = vec![dependency(name, EQ, evr)];
        all.extend(provides.iter().cloned());
        RpmPackage {
            name: name.into(),
            epoch: (parsed.epoch > 0).then_some(parsed.epoch as u32),
            version: parsed.version.into(),
            release: parsed.release.unwrap_or_default().into(),
            arch: Some("noarch".into()),
            vendor: None,
            source_rpm: None,
            install_time: None,
            provides: Vec::new(),
            requires: Vec::new(),
            recommends: Vec::new(),
            supplements: Vec::new(),
            files: Vec::new(),
            dependencies: Dependencies {
                provides: all,
                ..Dependencies::default()
            },
        }
    }

    fn file(path: &str, state: i64) -> RpmFile {
        RpmFile {
            path: path.into(),
            mode: 0o100_644,
            flags: 0,
            digest: String::new(),
            link: String::new(),
            state,
            user: "root".into(),
            group: "root".into(),
        }
    }

    #[test]
    fn requirements_conflicts_and_obsoletes_against_the_set() {
        let tree = TempTree::new();
        tree.dir("/usr/bin").link("/bin", "usr/bin");
        let fs = RootFs::new(tree.root()).unwrap();
        let packages = vec![
            package("p1", "1.0-1", &[dependency("virt", EQ, "3.0")]),
            package("p2", "2.0-1", &[]),
            package("old", "5.0-1", &[dependency("old-virt", 0, "")]),
            package("self", "1-1", &[dependency("v", 0, "")]),
        ];
        let files = vec![
            vec![file("/usr/bin/tool", 0), file("/usr/bin/gone", 1)],
            vec![],
            vec![],
            vec![],
        ];
        let set = DepSet::new(&fs, &packages, &files);
        let met = |name: &str, flags: u32, version: &str| {
            set.requirement_met(&dependency(name, flags, version))
        };
        assert!(met("virt", LT, "3.0-5"));
        assert!(!met("p2", GT, "2.0"));
        assert!(met("/bin/tool", 0, ""));
        assert!(!met("/usr/bin/gone", 0, ""));
        assert!(!met("/usr/bin/", 0, ""));
        assert!(met("(p1 with virt)", 0, ""));
        assert!(!met("(p2 with virt)", 0, ""));
        assert!(met("(p1 without p2)", 0, ""));
        assert!(!met("(p1 without virt)", 0, ""));
        assert!(met("(p2 if p1)", 0, ""));
        assert!(met("(missing if absent)", 0, ""));
        assert!(!met("(missing if p1 else absent)", 0, ""));
        assert!(met("(missing unless p1)", 0, ""));
        // A package never conflicts with or obsoletes itself.
        assert_eq!(
            set.conflicting(3, &dependency("v", 0, "")),
            Vec::<usize>::new()
        );
        assert_eq!(set.conflicting(3, &dependency("p2", LT, "3")), [1]);
        assert_eq!(
            set.conflicting(3, &dependency("(p1 and p2)", 0, "")),
            [0, 1]
        );
        assert!(
            set.conflicting(3, &dependency("(p1 and absent)", 0, ""))
                .is_empty()
        );
        assert_eq!(
            set.conflicting(3, &dependency("(p1 unless absent)", 0, "")),
            [0]
        );
        // A conflict whose condition does not call for it matches nothing.
        assert!(
            set.conflicting(3, &dependency("(p1 unless p2)", 0, ""))
                .is_empty()
        );
        assert!(
            set.conflicting(3, &dependency("(p1 if absent)", 0, ""))
                .is_empty()
        );
        assert_eq!(set.conflicting(1, &dependency("/bin/tool", 0, "")), [0]);
        // Obsoletes match package names only.
        assert_eq!(set.obsoleted(0, &dependency("old", LT, "1:1")), [2]);
        assert!(set.obsoleted(0, &dependency("old-virt", 0, "")).is_empty());
        assert!(set.obsoleted(0, &dependency("old", LT, "5.0")).is_empty());
    }
}
