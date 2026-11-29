//! A DATEV preview of one month: its bookings as Konto / Gegenkonto / Umsatz
//! lines, read from the period index, pinned to a head — without the months
//! before it.
use doubleentry::prelude::*;
use doubleentry::store::MemoryStore;

const START: Date = date!("2026-01-01");

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let books = Ledger::new(MemoryStore::new(), LedgerId::new("example.com/acme")?).await?;
    books.declare_currency(EUR, 2, START).await?;
    books.define_months(2026, 1..=2).await?;
    for (path, kind) in [
        ("Assets:Receivables", AccountKind::Asset),
        ("Income:Sales", AccountKind::Income),
        ("Liabilities:VAT", AccountKind::Liability),
    ] {
        books.open(path, kind, START).await?;
    }
    for (key, day) in [
        ("inv-1", date!("2026-01-20")),
        ("inv-2", date!("2026-02-03")),
    ] {
        let invoice = Entry::new(key, day)
            .debit("Assets:Receivables", amount!("119.00"), EUR)
            .credit("Income:Sales", amount!("100.00"), EUR)
            .credit("Liabilities:VAT", amount!("19.00"), EUR);
        books.record(invoice).await?;
    }
    let head = books.head().await?; // the preview's snapshot
    let mut lines = Vec::new();
    let mut february = books.bookings("2026-02", Some(head)).await?;
    while let Some(page) = february.next_page(500).await? {
        for booking in page {
            for pair in booking.pairs {
                let umsatz = pair.minor_units; // in cents: exponent 2
                lines.push(format!(
                    "{umsatz};S;{};{};{}",
                    pair.debit_path, pair.credit_path, booking.entry.key
                ));
            }
        }
    }
    assert_eq!(lines.len(), 2); // 100.00 sales and 19.00 VAT against the receivable
    for line in &lines {
        println!("{line}");
    }
    Ok(())
}
