//! Without the `getrandom` feature the crate draws no randomness: an
//! unsalted memo is refused (114) with its remedies, alone or in a batch,
//! and a salt source or a salted memo records as with the feature.
#![cfg(not(feature = "getrandom"))]
#![allow(clippy::unwrap_used, clippy::panic)]

use doubleentry::prelude::*;
use doubleentry::{MemoSalt, Rejection};

fn books() -> Journal {
    let mut books = Journal::new(LedgerId::new("example.com/acme").unwrap());
    books.declare_currency(EUR, 2, date!("2026-01-01")).unwrap();
    books
        .open("Assets:Bank", AccountKind::Asset, date!("2026-01-01"))
        .unwrap();
    books
        .open("Income:Sales", AccountKind::Income, date!("2026-01-01"))
        .unwrap();
    books.define_months(2026, 1..=1).unwrap();
    books
}

fn sale(key: &str) -> Entry {
    Entry::new(key, date!("2026-01-10"))
        .debit("Assets:Bank", amount!("10.00"), EUR)
        .credit("Income:Sales", amount!("10.00"), EUR)
}

/// 029-consumer-feedback/SR-001
#[test]
fn an_unsalted_memo_is_refused_with_its_remedies() {
    let mut books = books();
    let size = books.head().size;
    let error = books.record(sale("a").memo("hello")).unwrap_err();
    assert_eq!(error.rejection(), Some(&Rejection::MemoSaltMissing));
    let text = error.to_string();
    assert!(
        text.contains("getrandom")
            && text.contains("with_salt_source")
            && text.contains("memo_salted"),
        "{text}"
    );
    let error = books
        .record_batch([sale("b"), sale("c").memo("in a batch")])
        .unwrap_err();
    assert!(error.to_string().contains("[114]"), "{error}");
    assert_eq!(books.head().size, size);
    books.record(sale("d")).unwrap();
    books
        .record(sale("e").memo_salted("salted", MemoSalt([9; 16])))
        .unwrap();
}

#[test]
fn a_salt_source_records_memos() {
    let mut books = books().with_salt_source(|| MemoSalt([7; 16]));
    books.record(sale("a").memo("hello")).unwrap();
}
