#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(choice) = data.first() {
        nagi_parser_regressions::writer_markdown(*choice);
    }
});
