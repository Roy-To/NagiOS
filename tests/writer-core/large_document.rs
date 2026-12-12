use super::*;
use std::time::{Duration, Instant};

const PARAGRAPHS: usize = 10_000;

fn limits() -> Limits {
    Limits {
        max_objects: PARAGRAPHS + 2, // document, section and one ID per paragraph
        ..Limits::default()
    }
}

fn large_document() -> Document {
    let mut id = 1;
    let imported = import(
        Format::PlainText,
        &vec!["春の記録 Writer"; PARAGRAPHS].join("\n\n"),
        DocumentId(ObjectId(id)),
        || {
            id += 1;
            Ok(ObjectId(id))
        },
        limits(),
        provenance(),
    )
    .unwrap();
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    assert_eq!(imported.document.sections[0].blocks.len(), PARAGRAPHS);
    imported.document
}

#[test]
fn h10_full_id_budget_allows_edits_and_rolls_back_oversized_batches() {
    let original = large_document();
    assert_eq!(original.issued_ids.len(), limits().max_objects);
    let mut writer = Engine::open(original.clone(), limits()).unwrap();
    let section = &original.sections[0];
    let last = section.blocks.last().unwrap().id;
    let style = Operation::ApplyStyle {
        object: last,
        style: "Quote".into(),
    };
    let insert = Operation::InsertBlock {
        section: section.id,
        index: PARAGRAPHS,
        block: Block::new(ObjectId(last.0 + 1), BlockKind::Paragraph("extra".into())),
    };
    assert_eq!(
        writer.apply(original.revision, &[style.clone(), insert], provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(writer.history().len(), 1);
    assert!(writer.document() == &original);

    // A change to an existing paragraph needs no extra identity.
    edit(&mut writer, style);
    assert_eq!(writer.document().block(last).unwrap().style, "Quote");
    assert!(writer.document().issued_ids == original.issued_ids);
    assert!(writer.history()[0].document == original);
}

fn measure(doc: &Document, index: usize, op: &Operation, expected: &Block) -> Duration {
    // Start every sample with the same single revision. Only time apply.
    let mut writer = Engine::open(doc.clone(), limits()).unwrap();
    let source = provenance();
    let operations = std::slice::from_ref(op);
    let start = Instant::now();
    let result = writer.apply(doc.revision, operations, source);
    let elapsed = start.elapsed();
    result.unwrap();

    let edited = writer.document();
    assert_eq!(edited.revision, RevisionId(doc.revision.0 + 1));
    let before = &doc.sections[0].blocks;
    let after = &edited.sections[0].blocks;
    assert_eq!(after.len(), PARAGRAPHS);
    assert_eq!(&after[index], expected);
    assert!(after[..index] == before[..index]);
    assert!(after[index + 1..] == before[index + 1..]);
    elapsed
}

#[test]
#[ignore = "opt-in host timing, run with --release --ignored --nocapture"]
fn time_edits_10k_paragraphs() {
    const WARMUP: usize = 5;
    const SAMPLES: usize = 51;
    let doc = large_document();
    let mut cases = Vec::new();
    for index in [0, PARAGRAPHS / 2, PARAGRAPHS - 1] {
        let block = &doc.sections[0].blocks[index];
        let mut replaced = block.clone();
        replaced.kind = BlockKind::Paragraph("秋の記録 Writer".into());
        cases.push((
            index,
            "ReplaceText",
            Operation::ReplaceText {
                object: block.id,
                range: 0.."春".len(),
                text: "秋".into(),
            },
            replaced,
        ));
        let mut styled = block.clone();
        styled.style = "Quote".into();
        cases.push((
            index,
            "ApplyStyle",
            Operation::ApplyStyle {
                object: block.id,
                style: "Quote".into(),
            },
            styled,
        ));
    }

    // Interleave the six cases and rotate which one runs first.
    let mut samples = vec![Vec::new(); cases.len()];
    for run in 0..WARMUP + SAMPLES {
        for offset in 0..cases.len() {
            let i = (run + offset) % cases.len();
            let (index, _, op, expected) = &cases[i];
            let elapsed = measure(&doc, *index, op, expected);
            if run >= WARMUP {
                samples[i].push(elapsed);
            }
        }
    }
    for ((index, name, _, _), mut times) in cases.into_iter().zip(samples) {
        times.sort_unstable();
        let median = times[SAMPLES / 2];
        let p95 = times[(95 * SAMPLES).div_ceil(100) - 1];
        println!(
            "{name} paragraph={}/{PARAGRAPHS} n={SAMPLES} median_us={} p95_us={}",
            index + 1,
            median.as_micros(),
            p95.as_micros()
        );
    }
}
