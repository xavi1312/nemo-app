//! Overlap resolution between detections.

use super::{Confidence, Hit};

/// Removes overlapping hits and returns the survivors sorted by position.
///
/// Replaceable hits (`Medium` and `High`) that overlap form a cluster. The
/// cluster keeps the rule, category and confidence of its best hit (the
/// longest; on equal length, the more confident; on a full tie, the earliest
/// in input order), but its span grows to cover the whole cluster, so no byte
/// of a confident detection is ever left out.
///
/// Uncertain hits (`Low`) never compete with them: each one overlapping a
/// replaceable hit is dropped, and the rest are clustered the same way among
/// themselves, so a doubtful match can never hide a confident one.
///
/// `text` is the text the hits were detected in; it is used to rebuild the
/// value of grown spans. Runs in `O(n log n)`.
pub fn resolve_overlaps(text: &str, hits: Vec<Hit>) -> Vec<Hit> {
    let (confident, uncertain): (Vec<_>, Vec<_>) = hits
        .into_iter()
        .partition(|h| h.confidence > Confidence::Low);
    let mut kept = merge_clusters(text, confident);
    // Filter each uncertain hit on its own before clustering, so one that
    // touches nothing confident is never lost through a neighbour that does.
    let uncertain: Vec<Hit> = uncertain
        .into_iter()
        .filter(|h| !overlaps_any(&kept, h))
        .collect();
    let extra = merge_clusters(text, uncertain);
    kept.extend(extra);
    kept.sort_by_key(|h| h.start);
    kept
}

/// Groups overlapping hits and returns one hit per group, sorted by start.
fn merge_clusters(text: &str, hits: Vec<Hit>) -> Vec<Hit> {
    // Remember the input order to break full ties deterministically.
    let mut indexed: Vec<(usize, Hit)> = hits.into_iter().enumerate().collect();
    indexed.sort_by_key(|(_, h)| h.start);

    let mut merged = Vec::new();
    let mut iter = indexed.into_iter().peekable();
    while let Some(first) = iter.next() {
        let mut end = first.1.end;
        let mut best = first;
        let mut start = best.1.start;
        while let Some(next) = iter.next_if(|(_, h)| h.start < end) {
            start = start.min(next.1.start);
            end = end.max(next.1.end);
            if is_better(&next, &best) {
                best = next;
            }
        }
        let mut hit = best.1;
        if hit.start != start || hit.end != end {
            hit.start = start;
            hit.end = end;
            hit.value = text.get(start..end).unwrap_or_default().to_owned();
        }
        merged.push(hit);
    }
    merged
}

fn is_better((a_order, a): &(usize, Hit), (b_order, b): &(usize, Hit)) -> bool {
    len(a)
        .cmp(&len(b))
        .then(a.confidence.cmp(&b.confidence))
        .then(b_order.cmp(a_order))
        .is_gt()
}

/// `sorted` must be sorted by start and free of overlaps.
fn overlaps_any(sorted: &[Hit], hit: &Hit) -> bool {
    // First kept hit that ends after `hit` starts; it overlaps if it also
    // starts before `hit` ends.
    let i = sorted.partition_point(|k| k.end <= hit.start);
    sorted.get(i).is_some_and(|k| k.start < hit.end)
}

fn len(hit: &Hit) -> usize {
    hit.end - hit.start
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::Category;

    const TEXT: &str = "abcdefghijklmnopqrstuvwxyz";

    fn hit(start: usize, end: usize, rule_id: &'static str, confidence: Confidence) -> Hit {
        Hit {
            start,
            end,
            value: TEXT[start..end].to_owned(),
            rule_id,
            category: Category::Identity,
            confidence,
            reason: None,
        }
    }

    fn resolve(hits: Vec<Hit>) -> Vec<Hit> {
        resolve_overlaps(TEXT, hits)
    }

    fn rules(hits: &[Hit]) -> Vec<&'static str> {
        hits.iter().map(|h| h.rule_id).collect()
    }

    #[test]
    fn longest_hit_wins() {
        let resolved = resolve(vec![
            hit(0, 5, "short", Confidence::High),
            hit(0, 10, "long", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["long"]);
        assert_eq!((resolved[0].start, resolved[0].end), (0, 10));
    }

    #[test]
    fn equal_length_goes_to_higher_confidence() {
        let resolved = resolve(vec![
            hit(2, 8, "medium", Confidence::Medium),
            hit(2, 8, "high", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["high"]);
    }

    #[test]
    fn full_tie_keeps_the_first_in_input_order() {
        let resolved = resolve(vec![
            hit(0, 6, "first", Confidence::Medium),
            hit(0, 6, "second", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["first"]);
    }

    #[test]
    fn non_overlapping_hits_all_survive_sorted_by_position() {
        let resolved = resolve(vec![
            hit(10, 12, "b", Confidence::High),
            hit(0, 4, "a", Confidence::Medium),
            hit(4, 6, "touching", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["a", "touching", "b"]);
    }

    #[test]
    fn partial_overlap_grows_the_winner_to_the_union() {
        let resolved = resolve(vec![
            hit(0, 6, "left", Confidence::High),
            hit(4, 12, "right", Confidence::Medium),
        ]);
        assert_eq!(rules(&resolved), ["right"]);
        assert_eq!((resolved[0].start, resolved[0].end), (0, 12));
        assert_eq!(resolved[0].value, &TEXT[0..12]);
    }

    #[test]
    fn chained_overlaps_form_one_cluster() {
        let resolved = resolve(vec![
            hit(0, 4, "a", Confidence::High),
            hit(3, 9, "b", Confidence::Medium),
            hit(8, 11, "c", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["b"]);
        assert_eq!((resolved[0].start, resolved[0].end), (0, 11));
    }

    #[test]
    fn uncertain_hit_never_hides_a_confident_one() {
        let resolved = resolve(vec![
            hit(0, 20, "uncertain_long", Confidence::Low),
            hit(5, 10, "confident_short", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["confident_short"]);
        assert_eq!((resolved[0].start, resolved[0].end), (5, 10));
    }

    #[test]
    fn uncertain_hit_survives_where_nothing_confident_overlaps() {
        let resolved = resolve(vec![
            hit(0, 4, "confident", Confidence::High),
            hit(10, 14, "uncertain", Confidence::Low),
            hit(11, 13, "uncertain_inner", Confidence::Low),
        ]);
        assert_eq!(rules(&resolved), ["confident", "uncertain"]);
    }

    #[test]
    fn uncertain_hit_is_not_lost_through_a_neighbour_that_touches_a_confident_one() {
        let resolved = resolve(vec![
            hit(0, 5, "uncertain_a", Confidence::Low),
            hit(4, 12, "uncertain_b", Confidence::Low),
            hit(10, 14, "confident", Confidence::High),
        ]);
        assert_eq!(rules(&resolved), ["uncertain_a", "confident"]);
    }

    #[test]
    fn many_disjoint_hits_resolve_quickly() {
        let text = "x".repeat(400_000);
        let hits: Vec<Hit> = (0..100_000)
            .map(|i| Hit {
                start: i * 4,
                end: i * 4 + 3,
                value: "xxx".to_owned(),
                rule_id: "r",
                category: Category::Person,
                confidence: if i % 2 == 0 {
                    Confidence::Low
                } else {
                    Confidence::Medium
                },
                reason: None,
            })
            .collect();
        // A quadratic scan would need ~10^10 comparisons; the loose bound only
        // catches that, not ordinary slowness of a loaded CI machine.
        let started = std::time::Instant::now();
        let resolved = resolve_overlaps(&text, hits);
        assert_eq!(resolved.len(), 100_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "took {:?}",
            started.elapsed()
        );
    }
}
