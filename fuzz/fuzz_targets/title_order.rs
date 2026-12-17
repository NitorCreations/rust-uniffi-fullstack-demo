//! Fuzzes the natural title order used to sort note lists.
//!
//! `sort_by` may panic or misorder when its comparator is not a total order,
//! so the comparator must be reflexive, antisymmetric, and transitive, and equal only for identical titles.
#![no_main]

use std::cmp::Ordering;

use api_types::natural_title_cmp;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|titles: (String, String, String)| {
    let (a, b, c) = titles;
    assert_eq!(natural_title_cmp(&a, &a), Ordering::Equal);
    let ab = natural_title_cmp(&a, &b);
    assert_eq!(ab, natural_title_cmp(&b, &a).reverse());
    assert_eq!(ab == Ordering::Equal, a == b);
    let bc = natural_title_cmp(&b, &c);
    if ab != Ordering::Greater && bc != Ordering::Greater {
        assert_ne!(natural_title_cmp(&a, &c), Ordering::Greater);
    }
});
