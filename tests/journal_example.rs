//! The quick-start `Journal` example, run as a test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use doubleentry::{AccountKind, Entry, Error, Journal, LedgerId, amount, currency::EUR, date};

#[test]
fn the_design_example_records_and_proves() -> Result<(), Error> {
    let books = Journal::new(LedgerId::new("example.com/acme")?); // P = 2
    let mut books = books.as_actor("setup"); // actor for master data
    books.declare_currency(EUR, 2, date!("2026-01-01"))?;
    books.open("Assets:Cash", AccountKind::Asset, date!("2026-01-01"))?;
    books.open("Income:Sales", AccountKind::Income, date!("2026-01-01"))?;
    books.define_period("2026-03", date!("2026-03-01"), date!("2026-03-31"))?;

    let rec = books.record(
        Entry::new("invoice-2026-0001", date!("2026-03-15"))
            .debit("Assets:Cash", amount!("1190.00"), EUR)
            .credit("Income:Sales", amount!("1190.00"), EUR),
    )?; // Ok(Recorded) | Err(Error::Rejected(r))
    let proof = books.prove_entry(rec.id)?; // verifies against books.head()

    let position = usize::try_from(rec.position).unwrap();
    let leaf = books.leaves().nth(position).unwrap();
    proof.verify_record::<2>(&books.head(), leaf.bytes).unwrap();
    assert_eq!(books.actor(), "setup");
    assert!(!rec.replayed);
    books.audit()?;
    Ok(())
}

/// konto (2026-11-29): a host keeps leaf bytes and memos in its own tables
/// and rebuilds its journal from them.
mod rebuild {
    use doubleentry::store::MemoPlain;
    use doubleentry::{
        AccountKind, Entry, Error, Journal, LedgerId, MemoSalt, ReplayLeaf, amount, currency::EUR,
        date,
    };

    fn books() -> (Journal, doubleentry::EntryId) {
        let mut books = Journal::new(LedgerId::new("example.com/konto").unwrap())
            .with_salt_source(|| MemoSalt([3; 16]));
        books.declare_currency(EUR, 2, date!("2026-01-01")).unwrap();
        books
            .open(
                "Assets:Receivables",
                AccountKind::Asset,
                date!("2026-01-01"),
            )
            .unwrap();
        books
            .open("Income:Sales", AccountKind::Income, date!("2026-01-01"))
            .unwrap();
        books.define_months(2026, 1..=1).unwrap();
        let bill = books
            .record(
                Entry::new("bill-1", date!("2026-01-05"))
                    .debit("Assets:Receivables", amount!("119.00"), EUR)
                    .credit("Income:Sales", amount!("119.00"), EUR)
                    .memo("Erika Mustermann"),
            )
            .unwrap();
        (books, bill.id)
    }

    /// The host's tables: (position, bytes) and the memos by position.
    type Tables = (Vec<(u64, Vec<u8>)>, Vec<(u64, MemoPlain)>);

    fn stored(books: &Journal) -> Tables {
        let leaves = books
            .leaves()
            .map(|leaf| (leaf.position, leaf.bytes.to_vec()))
            .collect();
        let memos = books
            .leaves()
            .filter_map(|leaf| Some((leaf.position, leaf.memo?.clone())))
            .collect();
        (leaves, memos)
    }

    fn rebuild(
        books: &Journal,
        leaves: &[(u64, Vec<u8>)],
        memos: &[(u64, MemoPlain)],
    ) -> Result<Journal, Error> {
        Journal::from_log(
            books.id(),
            leaves.iter().map(|(position, bytes)| {
                let leaf = ReplayLeaf::new(*position, bytes);
                match memos.iter().find(|(at, _)| at == position) {
                    Some((_, memo)) => leaf.with_memo(memo),
                    None => leaf,
                }
            }),
        )
    }

    /// 029-consumer-feedback/SR-007
    #[test]
    fn owned_bytes_rebuild_and_tampering_fails() {
        let (books, bill) = books();
        let (leaves, memos) = stored(&books);
        let rebuilt = rebuild(&books, &leaves, &memos).unwrap();
        assert_eq!(rebuilt.head(), books.head());
        assert_eq!(rebuilt.memo(bill).as_deref(), Some("Erika Mustermann"));

        let without = rebuild(&books, &leaves, &[]).unwrap();
        assert_eq!(without.head(), books.head());
        assert_eq!(
            without.memo(bill),
            None,
            "a memo not given replays as erased"
        );

        let mut flipped = leaves.clone();
        let last = flipped.last_mut().unwrap();
        let byte = last.1.len() - 1;
        last.1[byte] ^= 1;
        assert!(matches!(
            rebuild(&books, &flipped, &memos),
            Err(Error::Integrity(_))
        ));

        let mut forged = memos.clone();
        forged[0].1.text = String::from("Max Mustermann");
        assert!(matches!(
            rebuild(&books, &leaves, &forged),
            Err(Error::Integrity(_))
        ));

        let gap: Vec<_> = leaves
            .iter()
            .filter(|(position, _)| *position != 2)
            .cloned()
            .collect();
        assert!(matches!(
            rebuild(&books, &gap, &memos),
            Err(Error::Integrity(_))
        ));
    }
}
