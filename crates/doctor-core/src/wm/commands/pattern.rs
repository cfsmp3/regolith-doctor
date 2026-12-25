/// Whether the pattern has an unbalanced group, an unclosed class, or a
/// bare quantifier in a position where it cannot have an operand.
pub fn invalid_criterion_pattern(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut depth = 0;
    let mut in_class = false;
    let mut class_start = false;
    let mut after_caret = false;
    let mut bare = true;
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('Q') if !quoted => quoted = true,
                Some('E') if quoted => quoted = false,
                _ => {}
            }
            class_start = false;
            bare = false;
            continue;
        }
        if quoted {
            continue;
        }
        if in_class {
            if ch == '^' && class_start && !after_caret {
                after_caret = true;
                continue;
            }
            if ch == ']' && !class_start {
                in_class = false;
            } else if ch == '[' {
                if let Some(&marker @ (':' | '.' | '=')) = chars.peek() {
                    let mut end = chars.clone();
                    end.next();
                    while let Some(next) = end.next() {
                        if next == marker && end.peek() == Some(&']') {
                            end.next();
                            chars = end;
                            break;
                        }
                        if next == ']' {
                            break;
                        }
                    }
                }
            }
            class_start = false;
            continue;
        }
        match ch {
            '[' => {
                in_class = true;
                class_start = true;
                after_caret = false;
            }
            '(' => depth += 1,
            ')' if depth == 0 => return true,
            ')' => depth -= 1,
            '*' | '+' if bare => return true,
            _ => {}
        }
        bare = matches!(ch, '(' | '|');
    }
    in_class || depth != 0
}

#[cfg(test)]
mod tests {
    use super::invalid_criterion_pattern;

    #[test]
    fn checks_basic_pattern_structure_without_claiming_full_regex_validation() {
        for pattern in [
            "(",
            "a)",
            "([a])(",
            "[a",
            "[]",
            "*a",
            "+a",
            "(+a)",
            "a|*b",
            "[[:alpha:]",
        ] {
            assert!(invalid_criterion_pattern(pattern), "{pattern}");
        }
        for pattern in [
            "(a)",
            r"\(",
            r"a\\(b)",
            r"a\|*b",
            "[(]",
            "a[)]",
            "[^R]",
            "[[.x]]",
            "[])]",
            "[[:alpha:]()]",
            r"\Q()\E",
            "a**",
            "a{5,3}",
            "(?<dupe>a)(?<dupe>b)",
        ] {
            assert!(!invalid_criterion_pattern(pattern), "{pattern}");
        }
    }
}
