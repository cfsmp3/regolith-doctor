/// Levenshtein distance in characters.
pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous + usize::from(ca != *cb);
            previous = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::levenshtein;

    #[test]
    fn edit_distance_counts_characters_and_is_symmetric() {
        assert_eq!(levenshtein("é", ""), 1);
        assert_eq!(levenshtein("", "墨"), 1);
        assert_eq!(levenshtein("café", "café"), 0);
        assert_eq!(levenshtein("café", "cafés"), 1);
        assert_eq!(levenshtein("cafés", "cafe"), 2);
        assert_eq!(levenshtein("cafe", "cafés"), 2);
    }
}
