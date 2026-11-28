//! Overlap resolution between detections.

use super::{Confidence, Hit};

/// Removes overlapping hits and returns the survivors sorted by position.
///
/// Among replaceable hits (`Medium` and `High`), the longest wins; on equal
/// length, the more confident one; on a full tie, the earliest in input order.
/// Uncertain hits (`Low`) never compete with them: they are kept only where
/// they overlap no replaceable hit, so a doubtful match can never hide a
/// confident one.
pub fn resolve_overlaps(hits: Vec<Hit>) -> Vec<Hit> {
    let (confident, uncertain): (Vec<_>, Vec<_>) = hits
        .into_iter()
        .partition(|h| h.confidence > Confidence::Low);
    let mut kept = pick(confident, &[]);
    let extra = pick(uncertain, &kept);
    kept.extend(extra);
    kept.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    kept
}

/// Greedily keeps the best candidates that overlap neither `blocked` nor each other.
fn pick(mut candidates: Vec<Hit>, blocked: &[Hit]) -> Vec<Hit> {
    // Stable sort: full ties keep their input order.
    candidates.sort_by(|a, b| len(b).cmp(&len(a)).then(b.confidence.cmp(&a.confidence)));
    let mut kept: Vec<Hit> = Vec::new();
    for candidate in candidates {
        let collides = blocked
            .iter()
            .chain(kept.iter())
            .any(|k| overlaps(k, &candidate));
        if !collides {
            kept.push(candidate);
        }
    }
    kept
}

fn len(hit: &Hit) -> usize {
    hit.end - hit.start
}

fn overlaps(a: &Hit, b: &Hit) -> bool {
    a.start < b.end && b.start < a.end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::Category;

    fn hit(start: usize, end: usize, rule_id: &'static str, confidence: Confidence) -> Hit {
        Hit {
            start,
            end,
            value: "x".repeat(end - start),
            rule_id,
            category: Category::Identity,
            confidence,
        }
    }

    fn rules(hits: &[Hit]) -> Vec<&'static str> {
        hits.iter().map(|h| h.rule_id).collect()
    }

    #[test]
    fn longest_hit_wins() {
        let resolved = resolve_overlaps(vec![
            hit(0, 5, "short", Confidence::High),
            hit(0, 10, "long", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["long"]);
    }

    #[test]
    fn equal_length_goes_to_higher_confidence() {
        let resolved = resolve_overlaps(vec![
            hit(2, 8, "medium", Confidence::Medium),
            hit(2, 8, "high", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["high"]);
    }

    #[test]
    fn full_tie_keeps_the_first_in_input_order() {
        let resolved = resolve_overlaps(vec![
            hit(0, 6, "first", Confidence::Medium),
            hit(0, 6, "second", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["first"]);
    }

    #[test]
    fn non_overlapping_hits_all_survive_sorted_by_position() {
        let resolved = resolve_overlaps(vec![
            hit(10, 12, "b", Confidence::High),
            hit(0, 4, "a", Confidence::Medium),
            hit(4, 6, "touching", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["a", "touching", "b"]);
    }

    #[test]
    fn partial_overlap_drops_the_shorter() {
        let resolved = resolve_overlaps(vec![
            hit(0, 6, "left", Confidence::High),
            hit(4, 12, "right", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["right"]);
    }

    #[test]
    fn uncertain_hit_never_hides_a_confident_one() {
        let resolved = resolve_overlaps(vec![
            hit(0, 20, "uncertain_long", Confidence::Low),
            hit(5, 10, "confident_short", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["confident_short"]);
    }

    #[test]
    fn uncertain_hit_survives_where_nothing_confident_overlaps() {
        let resolved = resolve_overlaps(vec![
            hit(0, 4, "confident", Confidence::High),
            hit(10, 14, "uncertain", Confidence::Low),
            hit(11, 13, "uncertain_inner", Confidence::Low),
        ]);
        assert_eq!(rules(&resolved), ["confident", "uncertain"]);
    }
}
