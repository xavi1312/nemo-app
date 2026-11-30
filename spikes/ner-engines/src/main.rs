//! Spike: run the same XLM-R NER ONNX model with tract or ort and measure
//! quality on invented fixtures plus speed and memory on a long document.
//!
//! Usage: ner-engines-spike <model-dir> <model-file> <threads> <fixture>...
//! Fixtures mark gold entities inline as `[[PER:...]]`, `[[ORG:...]]`, `[[LOC:...]]`.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use tokenizers::Tokenizer;

const SEQ: usize = 512;
const STRIDE: usize = 64;
const PAD_ID: i64 = 1;
const BOS_ID: i64 = 0;
const EOS_ID: i64 = 2;
const LABELS: [&str; 9] = [
    "O", "B-DATE", "I-DATE", "B-PER", "I-PER", "B-ORG", "I-ORG", "B-LOC", "I-LOC",
];
/// Length of the speed benchmark text, roughly 20 pages of prose.
const BENCH_BYTES: usize = 60_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Span {
    start: usize,
    end: usize,
    label: String,
}

trait Engine {
    fn name(&self) -> String;
    /// Logits for one padded chunk: `SEQ * LABELS.len()` values.
    fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>>;
}

#[cfg(feature = "tract")]
mod tract_engine {
    use super::*;
    use tract_onnx::prelude::*;

    pub struct TractEngine {
        model: std::sync::Arc<TypedRunnableModel>,
    }

    impl TractEngine {
        pub fn load(path: &str) -> Result<Self> {
            let model = tract_onnx::onnx()
                .model_for_path(path)?
                .into_optimized()?
                .into_runnable()?;
            Ok(Self { model })
        }
    }

    impl Engine for TractEngine {
        fn name(&self) -> String {
            "tract".into()
        }
        fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>> {
            let ids = Tensor::from_shape(&[1, SEQ], ids)?;
            let mask = Tensor::from_shape(&[1, SEQ], mask)?;
            let out = self.model.run(tvec!(ids.into(), mask.into()))?;
            Ok(out[0].to_plain_array_view::<f32>()?.iter().copied().collect())
        }
    }
}

#[cfg(feature = "ort")]
mod ort_engine {
    use super::*;
    use ort::session::Session;
    use ort::session::builder::GraphOptimizationLevel;
    use ort::value::Tensor;

    pub struct OrtEngine {
        session: Session,
        threads: usize,
    }

    impl OrtEngine {
        pub fn load(path: &str, threads: usize) -> Result<Self> {
            let env = ort::init().build().map_err(|e| anyhow!("{e}"))?;
            let session = Session::builder(&env)
                .map_err(|e| anyhow!("{e}"))?
                .with_optimization_level(GraphOptimizationLevel::Level3)
                .map_err(|e| anyhow!("{e}"))?
                .with_intra_threads(threads)
                .map_err(|e| anyhow!("{e}"))?
                .commit_from_file(path)
                .map_err(|e| anyhow!("{e}"))?;
            Ok(Self { session, threads })
        }
    }

    impl Engine for OrtEngine {
        fn name(&self) -> String {
            format!("ort ({} threads)", self.threads)
        }
        fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>> {
            let ids = Tensor::from_array(([1usize, SEQ], ids.to_vec())).map_err(|e| anyhow!("{e}"))?;
            let mask =
                Tensor::from_array(([1usize, SEQ], mask.to_vec())).map_err(|e| anyhow!("{e}"))?;
            let out = self
                .session
                .run(ort::inputs!["input_ids" => ids, "attention_mask" => mask])
                .map_err(|e| anyhow!("{e}"))?;
            let (_, data) = out[0].try_extract_tensor::<f32>().map_err(|e| anyhow!("{e}"))?;
            Ok(data.to_vec())
        }
    }
}

fn load_engine(path: &str, threads: usize) -> Result<Box<dyn Engine>> {
    #[cfg(feature = "tract")]
    {
        let _ = threads;
        return Ok(Box::new(tract_engine::TractEngine::load(path)?));
    }
    #[cfg(feature = "ort")]
    {
        return Ok(Box::new(ort_engine::OrtEngine::load(path, threads)?));
    }
    #[allow(unreachable_code)]
    {
        let _ = (path, threads);
        bail!("build with --features tract or --features ort")
    }
}

/// Strip `[[LABEL:text]]` markup, returning plain text and gold spans.
fn parse_fixture(marked: &str) -> Result<(String, Vec<Span>)> {
    let mut text = String::new();
    let mut gold = Vec::new();
    let mut rest = marked;
    while let Some(open) = rest.find("[[") {
        text.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let close = after.find("]]").context("unclosed markup")?;
        let (label, value) = after[..close].split_once(':').context("markup without label")?;
        let start = text.len();
        text.push_str(value);
        gold.push(Span { start, end: text.len(), label: label.to_string() });
        rest = &after[close + 2..];
    }
    text.push_str(rest);
    Ok((text, gold))
}

/// Run NER over the whole text in overlapping 512-token windows.
fn predict(engine: &mut dyn Engine, tokenizer: &Tokenizer, text: &str) -> Result<(Vec<Span>, usize)> {
    // Encode once without special tokens and slide our own windows over it:
    // `<s>` + up to SEQ-2 tokens + `</s>`, overlapping by STRIDE tokens.
    let encoding = tokenizer.encode(text, false).map_err(|e| anyhow!("{e}"))?;
    let all_ids = encoding.get_ids();
    let total = all_ids.len();
    let body = SEQ - 2;
    let mut windows = Vec::new();
    let mut from = 0;
    loop {
        let to = (from + body).min(total);
        windows.push((from, to));
        if to == total {
            break;
        }
        from = to - STRIDE;
    }

    // Token index -> (centrality, label id).
    let mut best: HashMap<usize, (usize, usize)> = HashMap::new();
    for &(from, to) in &windows {
        let n = to - from;
        let mut ids: Vec<i64> = Vec::with_capacity(SEQ);
        ids.push(BOS_ID);
        ids.extend(all_ids[from..to].iter().map(|&i| i64::from(i)));
        ids.push(EOS_ID);
        let mut mask: Vec<i64> = vec![1; n + 2];
        ids.resize(SEQ, PAD_ID);
        mask.resize(SEQ, 0);
        let logits = engine.logits(&ids, &mask)?;
        for k in 0..n {
            let pos = k + 1;
            let row = &logits[pos * LABELS.len()..(pos + 1) * LABELS.len()];
            let label = (0..LABELS.len())
                .max_by(|&a, &b| row[a].total_cmp(&row[b]))
                .unwrap_or(0);
            let centrality = k.min(n - k);
            let entry = best.entry(from + k).or_insert((0, 0));
            if centrality >= entry.0 {
                *entry = (centrality, label);
            }
        }
    }
    let chunks = windows;

    // Token start offset -> (centrality, label id, end offset, word start).
    let mut by_offset: HashMap<usize, (usize, usize, usize, bool)> = HashMap::new();
    for (index, (centrality, label)) in best {
        let (mut start, end) = encoding.get_offsets()[index];
        // Metaspace offsets may include the preceding whitespace.
        while start < end && text[start..].starts_with(char::is_whitespace) {
            start += text[start..].chars().next().map_or(1, char::len_utf8);
        }
        if start == end {
            continue;
        }
        {
            let word_start = encoding.get_tokens()[index].starts_with('\u{2581}');
            by_offset.insert(start, (centrality, label, end, word_start));
        }
    }

    let mut tokens: Vec<_> = by_offset.into_iter().collect();
    tokens.sort_by_key(|(start, _)| *start);
    let mut spans: Vec<Span> = Vec::new();
    let mut current: Option<Span> = None;
    for (start, (_, label, end, word_start)) in tokens {
        let tag = LABELS[label];
        let continues_word = !word_start && current.as_ref().is_some_and(|c| c.end == start);
        if continues_word {
            if let Some(c) = current.as_mut() {
                c.end = end;
            }
            continue;
        }
        match tag.split_once('-') {
            Some(("I", kind)) if current.as_ref().is_some_and(|c| c.label == kind) => {
                if let Some(c) = current.as_mut() {
                    c.end = end;
                }
            }
            Some((_, kind)) => {
                spans.extend(current.take());
                current = Some(Span { start, end, label: kind.to_string() });
            }
            None => spans.extend(current.take()),
        }
    }
    spans.extend(current);
    spans.retain(|s| s.label != "DATE");
    Ok((spans, chunks.len()))
}

/// Predictions from the current rule-based detector, for comparison.
fn rules_baseline(detector: &nemo_core::Detector, text: &str) -> Vec<Span> {
    use nemo_core::{Category, Confidence};
    detector
        .detect(text)
        .into_iter()
        .filter(|h| h.confidence >= Confidence::Medium)
        .filter_map(|h| {
            let label = match h.category {
                Category::Person => "PER",
                Category::Organization => "ORG",
                _ => return None,
            };
            Some(Span { start: h.start, end: h.end, label: label.into() })
        })
        .collect()
}

#[derive(Default)]
struct Score {
    gold: usize,
    pred: usize,
    exact: usize,
    overlap: usize,
}

fn score(gold: &[Span], pred: &[Span], label: &str, text: &str, verbose: bool) -> Score {
    let g: Vec<_> = gold.iter().filter(|s| s.label == label).collect();
    let p: Vec<_> = pred.iter().filter(|s| s.label == label).collect();
    let mut s = Score { gold: g.len(), pred: p.len(), ..Score::default() };
    for gs in &g {
        if p.iter().any(|ps| ps.start == gs.start && ps.end == gs.end) {
            s.exact += 1;
        } else if p.iter().any(|ps| ps.start < gs.end && gs.start < ps.end) {
            s.overlap += 1;
        } else if verbose {
            println!("    missed {label}: {:?}", &text[gs.start..gs.end]);
        }
    }
    if verbose {
        for ps in &p {
            if !g.iter().any(|gs| ps.start < gs.end && gs.start < ps.end) {
                println!("    spurious {label}: {:?}", &text[ps.start..ps.end]);
            }
        }
    }
    s
}

fn report(name: &str, gold: &[Span], pred: &[Span], text: &str) {
    println!("  {name}");
    for label in ["PER", "ORG", "LOC"] {
        let s = score(gold, pred, label, text, true);
        println!(
            "    {label}: gold {} | predicted {} | exact {} | partial {}",
            s.gold, s.pred, s.exact, s.overlap
        );
    }
}

fn peak_rss_mib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map_or(0, |kib| kib / 1024)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        bail!("usage: {} <model-dir> <model-file> <threads> <fixture>...", args[0]);
    }
    let dir = &args[1];
    let threads: usize = args[3].parse()?;

    let mut tokenizer =
        Tokenizer::from_file(format!("{dir}/tokenizer.json")).map_err(|e| anyhow!("{e}"))?;
    tokenizer.with_truncation(None).map_err(|e| anyhow!("{e}"))?;
    tokenizer.with_padding(None);

    let t = Instant::now();
    let mut engine = load_engine(&format!("{dir}/{}", args[2]), threads)?;
    println!("engine: {} | model: {} | load: {:.2?}", engine.name(), args[2], t.elapsed());

    let detector = nemo_core::Detector::new()?;
    let mut bench = String::new();
    for path in &args[4..] {
        let (text, gold) = parse_fixture(&std::fs::read_to_string(path)?)?;
        println!("\n{path}");
        let (pred, _) = predict(engine.as_mut(), &tokenizer, &text)?;
        report("NER", &gold, &pred, &text);
        report("current rules", &gold, &rules_baseline(&detector, &text), &text);
        bench.push_str(&text);
        bench.push('\n');
    }

    let unit = bench.clone();
    while bench.len() < BENCH_BYTES {
        bench.push_str(&unit);
    }
    let t = Instant::now();
    let (_, chunks) = predict(engine.as_mut(), &tokenizer, &bench)?;
    let elapsed = t.elapsed();
    println!(
        "\nbenchmark: {} KiB, {chunks} chunks of {SEQ} tokens | total {:.2?} | per chunk {:.0?} | ~per page (3 KB) {:.2?} | peak RSS {} MiB",
        bench.len() / 1024,
        elapsed,
        elapsed / chunks as u32,
        elapsed.mul_f64(3000.0 / bench.len() as f64),
        peak_rss_mib()
    );
    Ok(())
}
