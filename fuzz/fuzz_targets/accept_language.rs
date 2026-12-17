//! Fuzzes `Accept-Language` negotiation.
//!
//! A language the site does not offer must never change the negotiated one.
#![no_main]

use fieldlog_web_common::Language;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|header: &str| {
    let language = Language::from_accept_language(header);
    assert_eq!(Language::from_accept_language(&format!("{header},zz")), language);
    assert_eq!(Language::from_accept_language(&format!("zz;q=1,{header}")), language);
});
