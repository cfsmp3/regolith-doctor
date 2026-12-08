//! Debian version numbers, as described in deb-version(7): parsing, the
//! validity rules and the ordering `dpkg --compare-versions` uses.

use std::cmp::Ordering;
use std::fmt;

/// A valid Debian version: `[epoch:]upstream-version[-debian-revision]`.
///
/// Equality and ordering follow dpkg, so `1.0`, `0:1.0` and `1.0-0` are
/// equal.
#[derive(Debug, Clone)]
pub struct Version {
    epoch: u32,
    upstream: String,
    revision: String,
}

/// Why a string is not a valid Debian version.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    /// The string is empty.
    #[error("the version is empty")]
    Empty,
    /// The string contains whitespace.
    #[error("the version contains whitespace")]
    Whitespace,
    /// The part before the first colon is not an unsigned number that fits
    /// dpkg's limit.
    #[error("the epoch is not a number dpkg accepts")]
    BadEpoch,
    /// Nothing follows the epoch, or nothing precedes the revision.
    #[error("the upstream version is empty")]
    EmptyUpstream,
    /// The upstream version does not start with a digit.
    #[error("the upstream version does not start with a digit")]
    UpstreamStart,
    /// The upstream version holds a character other than alphanumerics and
    /// `.+-:~`.
    #[error("the upstream version contains `{0}`")]
    UpstreamChar(char),
    /// A hyphen with nothing after it.
    #[error("the revision is empty")]
    EmptyRevision,
    /// The revision holds a character other than alphanumerics and `+.~`.
    #[error("the revision contains `{0}`")]
    RevisionChar(char),
}

impl Version {
    /// Parses a version. Everything deb-version(7) does not allow is an
    /// error, including what `dpkg --compare-versions` only warns about (an
    /// upstream version that does not start with a digit, or a character
    /// outside the allowed set).
    ///
    /// The epoch ends at the first colon and the revision starts after the
    /// last hyphen, as dpkg splits them.
    pub fn parse(text: &str) -> Result<Version, VersionError> {
        if text.is_empty() {
            return Err(VersionError::Empty);
        }
        if text.chars().any(char::is_whitespace) {
            return Err(VersionError::Whitespace);
        }
        let (epoch, rest) = match text.split_once(':') {
            Some((epoch, rest)) => (parse_epoch(epoch)?, rest),
            None => (0, text),
        };
        let (upstream, revision) = match rest.rsplit_once('-') {
            Some((upstream, revision)) => {
                if revision.is_empty() {
                    return Err(VersionError::EmptyRevision);
                }
                (upstream, revision)
            }
            None => (rest, ""),
        };
        if upstream.is_empty() {
            return Err(VersionError::EmptyUpstream);
        }
        if !upstream.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(VersionError::UpstreamStart);
        }
        if let Some(c) = upstream
            .chars()
            .find(|&c| !c.is_ascii_alphanumeric() && !".+-:~".contains(c))
        {
            return Err(VersionError::UpstreamChar(c));
        }
        if let Some(c) = revision
            .chars()
            .find(|&c| !c.is_ascii_alphanumeric() && !"+.~".contains(c))
        {
            return Err(VersionError::RevisionChar(c));
        }
        Ok(Version {
            epoch,
            upstream: upstream.to_owned(),
            revision: revision.to_owned(),
        })
    }
}

/// dpkg refuses epochs above `INT_MAX`.
fn parse_epoch(text: &str) -> Result<u32, VersionError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(VersionError::BadEpoch);
    }
    text.parse::<u32>()
        .ok()
        .filter(|&e| e <= i32::MAX as u32)
        .ok_or(VersionError::BadEpoch)
}

impl std::str::FromStr for Version {
    type Err = VersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Version::parse(text)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.epoch != 0 {
            write!(f, "{}:", self.epoch)?;
        }
        f.write_str(&self.upstream)?;
        if !self.revision.is_empty() {
            write!(f, "-{}", self.revision)?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.epoch
            .cmp(&other.epoch)
            .then_with(|| compare_part(&self.upstream, &other.upstream))
            .then_with(|| compare_part(&self.revision, &other.revision))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

/// Weight of one character in the non-digit runs: `~` before everything
/// (the end of the part included), then the end and digits, then letters,
/// then everything else.
fn weight(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(b'~') => -1,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(c) => i32::from(c) + 256,
    }
}

/// dpkg's comparison of an upstream version or a revision: alternating
/// runs of non-digits (compared by [`weight`]) and digits (compared as
/// numbers).
fn compare_part(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    let digit = |s: &[u8], k: usize| s.get(k).is_some_and(u8::is_ascii_digit);
    while i < a.len() || j < b.len() {
        while (i < a.len() && !digit(a, i)) || (j < b.len() && !digit(b, j)) {
            let order = weight(a.get(i).copied()).cmp(&weight(b.get(j).copied()));
            if order != Ordering::Equal {
                return order;
            }
            i += 1;
            j += 1;
        }
        while a.get(i) == Some(&b'0') {
            i += 1;
        }
        while b.get(j) == Some(&b'0') {
            j += 1;
        }
        let mut first_difference = Ordering::Equal;
        while digit(a, i) && digit(b, j) {
            if first_difference == Ordering::Equal {
                first_difference = a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
        if digit(a, i) {
            return Ordering::Greater;
        }
        if digit(b, j) {
            return Ordering::Less;
        }
        if first_difference != Ordering::Equal {
            return first_difference;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).expect(text)
    }

    #[test]
    fn versions_parse_from_str_as_parse_does() {
        assert_eq!("1:2.0-3".parse::<Version>().unwrap(), v("1:2.0-3"));
        assert!("".parse::<Version>().is_err());
    }

    #[test]
    fn splits_epoch_upstream_and_revision() {
        let version = v("1:1.3.1-1-1regolith-resolute");
        assert_eq!(version.epoch, 1);
        // The revision starts after the last hyphen, so Regolith's build
        // suffix splits there too.
        assert_eq!(version.upstream, "1.3.1-1-1regolith");
        assert_eq!(version.revision, "resolute");
        assert_eq!(version.to_string(), "1:1.3.1-1-1regolith-resolute");
        let version = v("1:2:3");
        assert_eq!((version.epoch, version.upstream.as_str()), (1, "2:3"));
        assert_eq!(v("0:4.22").to_string(), "4.22");
    }

    #[test]
    fn rejects_what_deb_version_does_not_allow() {
        use VersionError::*;
        for (text, error) in [
            ("", Empty),
            ("1.0 2", Whitespace),
            ("a:1", BadEpoch),
            (":1", BadEpoch),
            ("1.0-1:2", BadEpoch),
            ("2147483648:1", BadEpoch),
            ("1:", EmptyUpstream),
            ("1-", EmptyRevision),
            ("-1", EmptyUpstream),
            ("abc", UpstreamStart),
            ("~1", UpstreamStart),
            ("1_0", UpstreamChar('_')),
            ("1.0-a_b", RevisionChar('_')),
            ("1.0-1:2:3", BadEpoch),
        ] {
            assert_eq!(Version::parse(text).unwrap_err(), error, "{text}");
        }
        for ok in [
            "0",
            "1..2",
            "1~",
            "1+b1",
            "1.0-+1",
            "2147483647:1",
            "1:1.0-1-2",
        ] {
            assert!(Version::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn orders_like_dpkg() {
        // Each pair checked with `dpkg --compare-versions a lt b` (dpkg 1.23).
        for (lower, higher) in [
            ("1.0", "1.0-1"),
            ("1.0~rc1", "1.0"),
            ("1.0~~", "1.0~"),
            ("1.0a", "1.0+"),
            ("1.0", "1.0a"),
            ("1.0", "1.0.0"),
            ("9.9", "1:0.1"),
            ("1.0-1", "1.0-1regolith-noble"),
            ("1.3.1-1-1regolith-resolute", "1.3.1-1-2regolith-resolute"),
            (
                "4.11.0-1regolith-resolute",
                "4.11.0-1regolith1-1regolith-noble",
            ),
            (
                "2.1.1-1ubuntu1~ppa9-1regolith-noble",
                "2.1.1-1ubuntu2-1regolith-noble",
            ),
            ("0.18.1-1regolith-noble", "0.19"),
            ("1.2.0-1ubuntu1-1regolith-noble", "1.2.1"),
            ("10.1", "10.2-1"),
        ] {
            assert!(v(lower) < v(higher), "{lower} < {higher}");
            assert!(v(higher) > v(lower), "{higher} > {lower}");
        }
        for (a, b) in [("1.0", "1.0-0"), ("0:1.0", "1.0"), ("1.001", "1.1")] {
            assert_eq!(v(a), v(b), "{a} = {b}");
        }
    }
}
