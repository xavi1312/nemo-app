//! Splitting the token sequence into model windows and picking, for each
//! token, the prediction from the window where it is most central.

use std::ops::Range;

use super::{Engine, NerConfig, NerError};
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};

/// Label chosen for one text token and its softmax probability.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TokenPrediction {
    pub label: usize,
    pub prob: f32,
}

/// Token ranges of each window. `capacity` is the number of text tokens per
/// window (the window length minus the two special tokens); consecutive
/// windows share `overlap` tokens. The last window may be shorter.
pub(crate) fn plan_windows(tokens: usize, capacity: usize, overlap: usize) -> Vec<Range<usize>> {
    let mut windows = Vec::new();
    if tokens == 0 || capacity == 0 {
        return windows;
    }
    let step = capacity.saturating_sub(overlap).max(1);
    let mut start = 0;
    loop {
        let end = (start + capacity).min(tokens);
        windows.push(start..end);
        if end == tokens {
            return windows;
        }
        start += step;
    }
}

/// Distance from `index` to the nearest edge of `window`.
fn centrality(index: usize, window: &Range<usize>) -> usize {
    (index - window.start).min(window.end - 1 - index)
}

/// Runs the engine over every window and returns one prediction per token.
/// A token covered by two windows keeps the prediction from the window
/// where it is most central (the earlier window on a tie).
///
/// `cancel` is checked before each window, and a
/// [`ProgressEvent::DetectionProgress`] is sent after each one.
pub(crate) fn predict<E: Engine + ?Sized>(
    ids: &[i64],
    engine: &mut E,
    config: &NerConfig,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Vec<TokenPrediction>, NerError> {
    let seq = config.window;
    let labels = config.label_count();
    let special = config.special;
    let windows = plan_windows(ids.len(), seq - 2, config.overlap);
    let mut best: Vec<Option<(usize, TokenPrediction)>> = vec![None; ids.len()];
    let mut input = Vec::with_capacity(seq);
    let mut mask = Vec::with_capacity(seq);
    for (done, window) in windows.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(NerError::Cancelled);
        }
        input.clear();
        mask.clear();
        input.push(special.bos);
        input.extend_from_slice(&ids[window.clone()]);
        input.push(special.eos);
        mask.resize(input.len(), 1);
        input.resize(seq, special.pad);
        mask.resize(seq, 0);
        let logits = engine.logits(&input, &mask)?;
        if logits.len() != seq * labels {
            return Err(NerError::OutputShape {
                expected: seq * labels,
                actual: logits.len(),
            });
        }
        for (position, index) in window.clone().enumerate() {
            // Row 0 is the BOS token.
            let row = (position + 1) * labels;
            let prediction = classify(&logits[row..row + labels])?;
            let score = centrality(index, window);
            let slot = &mut best[index];
            if slot.is_none_or(|(current, _)| score > current) {
                *slot = Some((score, prediction));
            }
        }
        progress.event(ProgressEvent::DetectionProgress {
            done: done + 1,
            total: windows.len(),
        });
    }
    // A cancel during the last window still discards the result.
    if cancel.is_cancelled() {
        return Err(NerError::Cancelled);
    }
    best.into_iter()
        .map(|slot| {
            slot.map(|(_, prediction)| prediction)
                .ok_or(NerError::InconsistentEncoding)
        })
        .collect()
}

/// Softmax over one row of logits; the label is the argmax (the first one
/// on a tie).
fn classify(logits: &[f32]) -> Result<TokenPrediction, NerError> {
    if logits.iter().any(|value| !value.is_finite()) {
        return Err(NerError::NonFiniteOutput);
    }
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    let mut label = 0;
    let mut top = f32::NEG_INFINITY;
    for (index, &value) in logits.iter().enumerate() {
        let exp = (value - max).exp();
        sum += exp;
        if exp > top {
            top = exp;
            label = index;
        }
    }
    Ok(TokenPrediction {
        label,
        prob: top / sum,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::ner::SpecialTokens;
    use crate::progress::{NoProgress, ProgressEvent};

    const SPECIAL: SpecialTokens = SpecialTokens {
        bos: 0,
        eos: 2,
        pad: 1,
    };

    fn config(window: usize, overlap: usize) -> NerConfig {
        NerConfig::new(&["O", "B-PER", "I-PER"], SPECIAL)
            .unwrap()
            .with_window(window, overlap)
            .unwrap()
    }

    fn predict_all<E: Engine + ?Sized>(
        ids: &[i64],
        engine: &mut E,
        config: &NerConfig,
    ) -> Result<Vec<TokenPrediction>, NerError> {
        predict(ids, engine, config, &CancellationToken::new(), &NoProgress)
    }

    /// Collects the detection progress events.
    #[derive(Default)]
    struct Events(std::sync::Mutex<Vec<(usize, usize)>>);

    impl ProgressSink for Events {
        fn event(&self, event: ProgressEvent) {
            if let ProgressEvent::DetectionProgress { done, total } = event {
                self.0.lock().unwrap().push((done, total));
            }
        }
    }

    #[test]
    fn progress_is_reported_after_each_window() {
        let mut engine = WindowEngine::default();
        let events = Events::default();
        let ids = [10, 11, 12, 13, 14, 15, 16];
        predict(
            &ids,
            &mut engine,
            &config(6, 2),
            &CancellationToken::new(),
            &events,
        )
        .unwrap();
        assert_eq!(*events.0.lock().unwrap(), vec![(1, 3), (2, 3), (3, 3)]);
    }

    /// Cancels the token on its first call.
    struct CancelOnFirst<'a>(&'a CancellationToken, usize);

    impl Engine for CancelOnFirst<'_> {
        fn logits(&mut self, ids: &[i64], _mask: &[i64]) -> Result<Vec<f32>, NerError> {
            self.1 += 1;
            self.0.cancel();
            Ok(vec![0.0; ids.len() * 3])
        }
    }

    #[test]
    fn cancelling_stops_between_windows() {
        let cancel = CancellationToken::new();
        let mut engine = CancelOnFirst(&cancel, 0);
        let ids = [10, 11, 12, 13, 14, 15, 16];
        let result = predict(&ids, &mut engine, &config(6, 2), &cancel, &NoProgress);
        assert!(matches!(result, Err(NerError::Cancelled)));
        assert_eq!(engine.1, 1);
    }

    #[test]
    fn an_already_cancelled_token_never_calls_the_engine() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut engine = WindowEngine::default();
        let result = predict(&[10], &mut engine, &config(6, 2), &cancel, &NoProgress);
        assert!(matches!(result, Err(NerError::Cancelled)));
        assert!(engine.calls.is_empty());
    }

    #[test]
    fn plans_no_window_for_empty_input() {
        assert!(plan_windows(0, 510, 64).is_empty());
    }

    #[test]
    fn plans_one_window_for_short_input() {
        assert_eq!(plan_windows(3, 4, 2), vec![0..3]);
        assert_eq!(plan_windows(100, 510, 64), vec![0..100]);
    }

    #[test]
    fn plans_exact_multiples_without_empty_windows() {
        assert_eq!(plan_windows(4, 4, 2), vec![0..4]);
        assert_eq!(plan_windows(510, 510, 64), vec![0..510]);
        assert_eq!(plan_windows(8, 4, 0), vec![0..4, 4..8]);
        assert_eq!(plan_windows(6, 4, 2), vec![0..4, 2..6]);
    }

    #[test]
    fn plans_long_input_with_overlap() {
        assert_eq!(
            plan_windows(1000, 510, 64),
            vec![0..510, 446..956, 892..1000]
        );
        assert_eq!(plan_windows(7, 4, 2), vec![0..4, 2..6, 4..7]);
    }

    /// Records each call and labels every row with the call number, so the
    /// chosen label tells which window a prediction came from.
    #[derive(Default)]
    struct WindowEngine {
        calls: Vec<(Vec<i64>, Vec<i64>)>,
    }

    impl Engine for WindowEngine {
        fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>, NerError> {
            let window = self.calls.len();
            self.calls.push((ids.to_vec(), mask.to_vec()));
            let mut logits = vec![0.0; ids.len() * 3];
            for row in 0..ids.len() {
                logits[row * 3 + window % 3] = 4.0;
            }
            Ok(logits)
        }
    }

    #[test]
    fn empty_input_never_calls_engine() {
        let mut engine = WindowEngine::default();
        assert!(
            predict_all(&[], &mut engine, &config(6, 2))
                .unwrap()
                .is_empty()
        );
        assert!(engine.calls.is_empty());
    }

    #[test]
    fn windows_are_framed_and_padded() {
        let mut engine = WindowEngine::default();
        let predictions = predict_all(&[10, 11, 12], &mut engine, &config(6, 2)).unwrap();
        assert_eq!(predictions.len(), 3);
        assert_eq!(
            engine.calls,
            vec![(vec![0, 10, 11, 12, 2, 1], vec![1, 1, 1, 1, 1, 0])]
        );
    }

    #[test]
    fn overlapping_tokens_take_the_most_central_window() {
        // Text capacity 4, overlap 2: windows 0..4 and 2..6. Token 2 sits at
        // distance 1 from the edges of window 0 and 0 in window 1; token 3
        // the other way round.
        let mut engine = WindowEngine::default();
        let ids = [10, 11, 12, 13, 14, 15];
        let labels: Vec<usize> = predict_all(&ids, &mut engine, &config(6, 2))
            .unwrap()
            .iter()
            .map(|p| p.label)
            .collect();
        assert_eq!(engine.calls.len(), 2);
        assert_eq!(engine.calls[1].0, vec![0, 12, 13, 14, 15, 2]);
        assert_eq!(labels, vec![0, 0, 0, 1, 1, 1]);
    }

    #[test]
    fn three_windows_split_overlaps_by_centrality() {
        // Capacity 4, overlap 2 over 7 tokens: 0..4, 2..6, 4..7.
        let mut engine = WindowEngine::default();
        let ids = [10, 11, 12, 13, 14, 15, 16];
        let labels: Vec<usize> = predict_all(&ids, &mut engine, &config(6, 2))
            .unwrap()
            .iter()
            .map(|p| p.label)
            .collect();
        assert_eq!(engine.calls.len(), 3);
        assert_eq!(engine.calls[2].1, vec![1, 1, 1, 1, 1, 0]);
        assert_eq!(labels, vec![0, 0, 0, 1, 1, 2, 2]);
    }

    #[test]
    fn probabilities_come_from_softmax() {
        let mut engine = WindowEngine::default();
        let predictions = predict_all(&[10], &mut engine, &config(6, 2)).unwrap();
        let expected = 4.0_f32.exp() / (4.0_f32.exp() + 2.0);
        assert_eq!(predictions[0].label, 0);
        assert!((predictions[0].prob - expected).abs() < 1e-6);
    }

    struct BadEngine(Vec<f32>);

    impl Engine for BadEngine {
        fn logits(&mut self, _ids: &[i64], _mask: &[i64]) -> Result<Vec<f32>, NerError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn wrong_output_shape_is_an_error() {
        let result = predict_all(&[10], &mut BadEngine(vec![0.0; 5]), &config(6, 2));
        assert!(matches!(
            result,
            Err(NerError::OutputShape {
                expected: 18,
                actual: 5
            })
        ));
    }

    #[test]
    fn non_finite_output_is_an_error() {
        let result = predict_all(&[10], &mut BadEngine(vec![f32::NAN; 18]), &config(6, 2));
        assert!(matches!(result, Err(NerError::NonFiniteOutput)));
    }
}
