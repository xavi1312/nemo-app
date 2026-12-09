//! BIO aggregation of per-token labels into entity spans, using the label of
//! the first subtoken of each word.

use super::window::TokenPrediction;

/// Meaning of one model label. Entity types are indices into the
/// configuration's entity table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tag {
    Outside,
    Begin(usize),
    Inside(usize),
}

/// Span before edge trimming.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RawSpan {
    pub start: usize,
    pub end: usize,
    pub entity: usize,
    prob_sum: f32,
    words: usize,
}

impl RawSpan {
    /// Mean probability of the chosen label over the word-start tokens.
    pub fn score(&self) -> f32 {
        self.prob_sum / self.words.max(1) as f32
    }
}

impl RawSpan {
    fn open(start: usize, end: usize, entity: usize, prob: f32) -> Self {
        Self {
            start,
            end,
            entity,
            prob_sum: prob,
            words: 1,
        }
    }
}

/// Groups tokens into spans.
///
/// Only word-start tokens are classified: `O` closes the open span, `B-X`
/// opens a new one, and `I-X` extends an open span of type `X` or opens a
/// new one otherwise. A continuation subtoken (not a word start and
/// contiguous with the previous token) only extends the open span; one that
/// is not contiguous is treated as a word start. Tokens with empty offsets
/// (such as a lone metaspace) are ignored. All slices have the same length.
pub(crate) fn aggregate(
    offsets: &[(usize, usize)],
    word_start: &[bool],
    predictions: &[TokenPrediction],
    tags: &[Tag],
) -> Vec<RawSpan> {
    let mut spans = Vec::new();
    let mut current: Option<RawSpan> = None;
    let mut previous_end = None;
    let tokens = offsets.iter().zip(word_start).zip(predictions);
    for ((&(start, end), &starts_word), prediction) in tokens {
        if start == end {
            continue;
        }
        let continuation = !starts_word && previous_end == Some(start);
        previous_end = Some(end);
        if continuation {
            if let Some(span) = current.as_mut() {
                span.end = end;
            }
            continue;
        }
        let prob = prediction.prob;
        match tags.get(prediction.label).copied() {
            Some(Tag::Inside(entity)) if current.is_some_and(|span| span.entity == entity) => {
                if let Some(span) = current.as_mut() {
                    span.end = end;
                    span.prob_sum += prob;
                    span.words += 1;
                }
            }
            Some(Tag::Begin(entity) | Tag::Inside(entity)) => {
                spans.extend(current.replace(RawSpan::open(start, end, entity, prob)));
            }
            Some(Tag::Outside) | None => spans.extend(current.take()),
        }
    }
    spans.extend(current);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    const PER: usize = 0;
    const LOC: usize = 1;
    /// Label indices into `TAGS`.
    const O: usize = 0;
    const B_PER: usize = 1;
    const I_PER: usize = 2;
    const B_LOC: usize = 3;
    const I_LOC: usize = 4;
    const TAGS: [Tag; 5] = [
        Tag::Outside,
        Tag::Begin(PER),
        Tag::Inside(PER),
        Tag::Begin(LOC),
        Tag::Inside(LOC),
    ];

    /// Builds tokens from `(offsets, word_start, label, prob)`.
    fn run(tokens: &[((usize, usize), bool, usize, f32)]) -> Vec<(usize, usize, usize, f32)> {
        let offsets: Vec<_> = tokens.iter().map(|t| t.0).collect();
        let word_start: Vec<_> = tokens.iter().map(|t| t.1).collect();
        let predictions: Vec<_> = tokens
            .iter()
            .map(|t| TokenPrediction {
                label: t.2,
                prob: t.3,
            })
            .collect();
        aggregate(&offsets, &word_start, &predictions, &TAGS)
            .into_iter()
            .map(|s| (s.start, s.end, s.entity, s.score()))
            .collect()
    }

    #[test]
    fn begin_inside_sequence_forms_one_span() {
        // "Ona Puig Roca viu"
        let spans = run(&[
            ((0, 3), true, B_PER, 0.9),
            ((4, 8), true, I_PER, 0.8),
            ((9, 13), true, I_PER, 0.7),
            ((14, 17), true, O, 0.99),
        ]);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].0..spans[0].1, 0..13);
        assert_eq!(spans[0].2, PER);
        assert!((spans[0].3 - 0.8).abs() < 1e-6);
    }

    #[test]
    fn begin_after_begin_starts_a_new_span() {
        let spans = run(&[((0, 3), true, B_PER, 0.9), ((4, 8), true, B_PER, 0.9)]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(0, 3), (4, 8)]
        );
    }

    #[test]
    fn inside_after_a_different_type_starts_a_new_span() {
        let spans = run(&[
            ((0, 3), true, B_PER, 0.9),
            ((4, 8), true, I_LOC, 0.6),
            ((9, 12), true, I_LOC, 0.8),
        ]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1, s.2)).collect::<Vec<_>>(),
            vec![(0, 3, PER), (4, 12, LOC)]
        );
        assert!((spans[1].3 - 0.7).abs() < 1e-6);
    }

    #[test]
    fn inside_after_outside_starts_a_span() {
        let spans = run(&[((0, 2), true, O, 0.9), ((3, 8), true, I_LOC, 0.9)]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1, s.2)).collect::<Vec<_>>(),
            vec![(3, 8, LOC)]
        );
    }

    #[test]
    fn outside_closes_the_span() {
        let spans = run(&[
            ((0, 3), true, B_LOC, 0.9),
            ((4, 5), true, O, 0.9),
            ((6, 9), true, I_LOC, 0.9),
        ]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(0, 3), (6, 9)]
        );
    }

    #[test]
    fn continuation_subtokens_extend_and_do_not_vote() {
        // "Montalbán." as "Mont" "alb" "án" "." with noisy subtoken labels.
        let spans = run(&[
            ((0, 4), true, B_PER, 0.6),
            ((4, 7), false, O, 0.1),
            ((7, 10), false, B_LOC, 0.1),
            ((10, 11), false, O, 0.1),
        ]);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].0, spans[0].1, spans[0].2), (0, 11, PER));
        assert!((spans[0].3 - 0.6).abs() < 1e-6);
    }

    #[test]
    fn continuation_of_an_outside_word_stays_outside() {
        let spans = run(&[
            ((0, 2), true, O, 0.9),
            ((2, 4), false, B_PER, 0.9),
            ((5, 8), true, B_PER, 0.9),
        ]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(5, 8)]
        );
    }

    #[test]
    fn non_contiguous_subtoken_is_treated_as_a_word() {
        let spans = run(&[((0, 3), true, B_PER, 0.9), ((4, 6), false, O, 0.9)]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(0, 3)]
        );
    }

    #[test]
    fn empty_tokens_are_ignored() {
        let spans = run(&[
            ((0, 3), true, B_PER, 0.9),
            ((3, 3), true, O, 0.9),
            ((4, 8), true, I_PER, 0.9),
        ]);
        assert_eq!(
            spans.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            vec![(0, 8)]
        );
    }
}
