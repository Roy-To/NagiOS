//! Deterministic input variation for `cargo test`.
//!
//! libFuzzer explores far more inputs, but these bounded variations let the
//! ordinary test run exercise each check on malformed input without any
//! fuzzing tool installed.

/// Bytes that often change how text formats are split.
const INTERESTING: &[u8] = b"\0\r\n=#|`~>[]()<!-:,./\\ \t\xff\xe3";

/// Return `rounds` variations of every seed, the seeds themselves first.
pub fn variations(seeds: &[&[u8]], rounds: usize) -> Vec<Vec<u8>> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut output: Vec<Vec<u8>> = seeds.iter().map(|seed| seed.to_vec()).collect();
    for round in 0..rounds {
        let mut input = seeds[round % seeds.len()].to_vec();
        for _ in 0..=next(&mut state) % 4 {
            mutate(&mut input, &mut state, seeds);
        }
        output.push(input);
    }
    output
}

fn next(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state as usize
}

fn mutate(input: &mut Vec<u8>, state: &mut u64, seeds: &[&[u8]]) {
    let position = if input.is_empty() {
        0
    } else {
        next(state) % (input.len() + 1)
    };
    match next(state) % 6 {
        0 if position < input.len() => input[position] ^= 1 << (next(state) % 8),
        1 => input.insert(position, INTERESTING[next(state) % INTERESTING.len()]),
        2 if position < input.len() => {
            let end = (position + 1 + next(state) % 8).min(input.len());
            input.drain(position..end);
        }
        3 if position < input.len() => {
            let end = (position + 1 + next(state) % 16).min(input.len());
            let copy = input[position..end].to_vec();
            input.splice(position..position, copy);
        }
        4 => {
            let other = seeds[next(state) % seeds.len()];
            let start = next(state) % (other.len() + 1);
            input.splice(position..position, other[start..].iter().copied());
        }
        _ => input.truncate(position),
    }
}
