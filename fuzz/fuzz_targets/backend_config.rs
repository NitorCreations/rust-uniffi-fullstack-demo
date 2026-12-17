//! Fuzzes backend configuration parsing, which must turn any environment into a configuration or an error.
//!
//! The input is `NAME=value` lines, so the seed corpus can name the variables the backend reads.
#![no_main]

use std::collections::HashMap;
use std::ffi::OsString;

use backend::fuzzing::config_from_lookup;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let variables: HashMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
    let _ = config_from_lookup(|name| variables.get(name).map(OsString::from));
});
