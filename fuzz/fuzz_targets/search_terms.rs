#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    nagi_parser_regressions::search_terms::check(data);
});
