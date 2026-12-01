+++
title = "Export"
description = "Flat, verifiable rows for an auditor: Konto/Gegenkonto pairing, minor units, and a rebuildable root."
weight = 7
+++

## What to call

- [`Journal::export`](https://docs.rs/doubleentry/latest/doubleentry/struct.Journal.html#method.export)`(scope, head)`: an iterator of rows;
  [`Ledger::export`](https://docs.rs/doubleentry/latest/doubleentry/struct.Ledger.html#method.export)`(scope, head)`:
  [`ExportPages`](https://docs.rs/doubleentry/latest/doubleentry/export/struct.ExportPages.html), read with
  [`next_page`](https://docs.rs/doubleentry/latest/doubleentry/export/struct.ExportPages.html#method.next_page).
- [`ExportScope`](https://docs.rs/doubleentry/latest/doubleentry/export/enum.ExportScope.html): `All`,
  [`ExportScope::period`](https://docs.rs/doubleentry/latest/doubleentry/export/enum.ExportScope.html#method.period), `Positions`.
- [`ExportRow`](https://docs.rs/doubleentry/latest/doubleentry/export/enum.ExportRow.html): leaf, genesis, entry,
  posting, pair, document, rate, account, currency, period, seal and seal-total rows.
- For the recipient: [`export::verify`](https://docs.rs/doubleentry/latest/doubleentry/export/fn.verify.html)`(rows, &head)`
  ([`verify_with_precision`](https://docs.rs/doubleentry/latest/doubleentry/export/fn.verify_with_precision.html) for `P ≠ 2`),
  [`rebuild_entry`](https://docs.rs/doubleentry/latest/doubleentry/export/fn.rebuild_entry.html),
  [`pairs`](https://docs.rs/doubleentry/latest/doubleentry/export/fn.pairs.html).
- One period's bookings without the rest of the log:
  [`bookings`](https://docs.rs/doubleentry/latest/doubleentry/struct.Ledger.html#method.bookings)`(period, head)` →
  [`Booking`](https://docs.rs/doubleentry/latest/doubleentry/export/struct.Booking.html)s;
  [`is_sealed`](https://docs.rs/doubleentry/latest/doubleentry/export/struct.BookingPages.html#method.is_sealed)
  says whether the read is complete.

## The books as rows

An export is one pass over the log, in position order, up to a tree head (the
current one or one you pin, such as a signed checkpoint):

- a **leaf row** per record: position, kind, leaf hash;
- a **genesis row** (the ledger id) and a **period row** per period definition;
- an **entry row** per entry: id, key, dates, capture time, kind, period, memo
  commitment (and text and salt while not erased), reversal and hold fields;
- per entry, its **posting rows** (account handle and path, kind and class in
  force on the booking date, side, amount, currency, layer, dimensions),
  **pair rows** (Konto/Gegenkonto), **document rows** and **rate rows**;
- an **account row** per account master-data record and a **currency row** per
  declaration;
- a **seal row** per seal — with the period's entry count and the RFC 6962
  root over its entries' leaves — and a **seal-total row** per (currency,
  layer): balance-tree root, totals, posting count.

Policy and clearing records have their leaf row only.
**Amounts are integers**: minor units at the currency's exponent, with the
exponent beside them (`119.00 EUR` is `11900`, exponent `2`); never a formatted
decimal or a float.

```rust
use doubleentry::export::{ExportRow, ExportScope, verify};
use doubleentry::prelude::*;

let mut books = Journal::new(LedgerId::new("example.com/acme")?);
books.declare_currency(EUR, 2, date!("2026-01-01"))?;
books.open("Assets:Receivables", AccountKind::Asset, date!("2026-01-01"))?;
books.open("Income:Sales", AccountKind::Income, date!("2026-01-01"))?;
books.open("Liabilities:VAT", AccountKind::Liability, date!("2026-01-01"))?;
books.define_months(2026, 3..=3)?;
books.record(
    Entry::new("INV-1", date!("2026-03-15"))
        .document(Document::new("invoice", "INV-1")?)
        .debit("Assets:Receivables", amount!("119.00"), EUR)
        .credit("Income:Sales", amount!("100.00"), EUR)
        .credit("Liabilities:VAT", amount!("19.00"), EUR),
)?;

let head = books.head(); // or the head of a signed checkpoint
let rows: Vec<ExportRow> = books.export(ExportScope::period("2026-03"), Some(head))?.collect::<Result<_>>()?;

let postings: Vec<(String, i128, u8)> = rows
    .iter()
    .filter_map(|row| match row {
        ExportRow::Posting(p) => Some((p.path.to_string(), p.minor_units, p.exponent)),
        _ => None,
    })
    .collect();
assert_eq!(postings[0], ("Assets:Receivables".to_owned(), 11_900, 2));

let pairs: Vec<(String, String, i128)> = rows
    .iter()
    .filter_map(|row| match row {
        ExportRow::Pair(p) => Some((p.debit_path.to_string(), p.credit_path.to_string(), p.minor_units)),
        _ => None,
    })
    .collect();
assert_eq!(pairs, [
    ("Assets:Receivables".to_owned(), "Income:Sales".to_owned(), 10_000),
    ("Assets:Receivables".to_owned(), "Liabilities:VAT".to_owned(), 1_900),
]);

verify(rows, &head)?; // what the recipient runs
```

## Konto / Gegenkonto

German booking formats want every line as an amount from one account to one
counter-account. The export derives pairs deterministically per (currency,
layer):

1. each debit, in posting order, pairs with the first unused credit of the
   identical amount;
2. the rest are merged greedily: the first open debit with the first open
   credit, for the smaller remaining amount.

Each posting's pairs sum exactly to its amount; no pair joins two currencies or
layers. `pairs` is a pure function, so the recipient recomputes it.

## Scope and paging

`ExportScope::period(id)` exports the entries booked in that period and its seal;
`Positions(range)` the entries at the positions and no seal (a seal comes with
every entry of its period). **Leaf, genesis, account, currency and period rows
are always complete up to the head**, so a scoped export verifies like a full
one.
An unknown period is `Error::Query` (`UnknownPeriod`).

On a `Ledger`, `next_page(limit)` reads 1–1 000 rows per page (the limit is
clamped), each in one snapshot. Pinned to a head, the export ignores later
writes; the page size changes where pages break, never the rows.

```rust
use doubleentry::export::{ExportScope, verify};
use doubleentry::prelude::*;
use doubleentry::store::MemoryStore;

let books = Ledger::new(MemoryStore::new(), LedgerId::new("example.com/acme")?).await?;
books.declare_currency(EUR, 2, date!("2026-01-01")).await?;
books.open("Assets:Bank", AccountKind::Asset, date!("2026-01-01")).await?;
books.open("Income:Sales", AccountKind::Income, date!("2026-01-01")).await?;
books.define_months(2026, 3..=3).await?;
let sale = |key: &str| {
    Entry::new(key, date!("2026-03-15"))
        .debit("Assets:Bank", amount!("10.00"), EUR)
        .credit("Income:Sales", amount!("10.00"), EUR)
};
books.record(sale("sale-1").memo("cash sale")).await?;
let head = books.head().await?;
books.record(sale("sale-2")).await?; // after the pin: not in the export

let mut export = books.export(ExportScope::All, Some(head)).await?;
let mut rows = Vec::new();
while let Some(page) = export.next_page(500).await? {
    rows.extend(page);
}
verify(rows, &head)?;
```

`verify(rows, &head)` trusts nothing the exporter computed:

| Check | Error |
|---|---|
| every genesis, account, currency, period, entry and seal record rebuilds from its rows to its leaf hash | `RecordMismatch` |
| every row is the one the exporter derives from those records: account path, kind and class in force, exponents, pairs, periods, entry ids, seal totals | `RowMismatch` |
| every memo present re-commits to its commitment | `MemoMismatch` |
| every seal comes with exactly the entries it commits to | `SealIncomplete` |
| the leaf rows rebuild the head's size and root | `RootMismatch` |
| the rows are in order, each record with its rows | `Malformed` |

A recipient holding a [signed checkpoint](@/docs/assurance/transparency.md)
verifies its signature first and passes its head here.

## One period's bookings

A verifiable export reads every leaf below the head, because the recipient
rebuilds the root from them. A DATEV preview or a supplemental booking run needs
only the month: `bookings(period, head)` reads that period's entries from the
store's period index and the accounts they post to, so its cost grows with the
period, not with the ledger. Each `Booking` holds the entry row with its
posting, pair, document and rate rows — exactly the rows the period's export
emits for it — in log order, pinned like the export.

```rust
use doubleentry::prelude::*;
use doubleentry::store::MemoryStore;

let books = Ledger::new(MemoryStore::new(), LedgerId::new("example.com/acme")?).await?;
books.declare_currency(EUR, 2, date!("2026-01-01")).await?;
books.open("Assets:Receivables", AccountKind::Asset, date!("2026-01-01")).await?;
books.open("Income:Sales", AccountKind::Income, date!("2026-01-01")).await?;
books.open("Liabilities:VAT", AccountKind::Liability, date!("2026-01-01")).await?;
books.define_months(2026, 1..=2).await?;
books
    .record(
        Entry::new("invoice-7", date!("2026-02-03"))
            .debit("Assets:Receivables", amount!("119.00"), EUR)
            .credit("Income:Sales", amount!("100.00"), EUR)
            .credit("Liabilities:VAT", amount!("19.00"), EUR),
    )
    .await?;
books.seal_period("2026-01").await?;
books.seal_period("2026-02").await?;
let head = books.head().await?;
let mut february = books.bookings("2026-02", Some(head)).await?;
assert!(february.is_sealed()); // the last page checks the seal
while let Some(page) = february.next_page(500).await? {
    for booking in page {
        for pair in &booking.pairs {
            // Konto, Gegenkonto, Umsatz in minor units: one DATEV line each.
            println!("{} {} {}", pair.debit_path, pair.credit_path, pair.minor_units);
        }
    }
}
```

What the read proves depends on the period:

| Period at the head | Each booking | All of them |
|---|---|---|
| sealed (`is_sealed()`) | proven: every leaf it uses is included under the head | proven: the last page rebuilds the seal's entry count and root (`PeriodMismatch` otherwise) |
| open | proven | not decidable: the period can still grow |

Build a final batch (DATEV Festschreibung) from a sealed period. A head read
from the store itself proves the store consistent; a head from a
[signed checkpoint](@/docs/assurance/transparency.md) proves it honest. The
read trusts the store's indexes to list every account and currency record it
needs; `export` with `verify` checks those too.

## Data access (§ 147 Abs. 6 AO)

The export is the crate's side of *Datenüberlassung*: every booking with its
documents, rates, master data in force and seals, as rows that rebuild the
published hashes. The file format (DATEV EXTF, a GDPdU `index.xml` with its
tables, SAF-T) is the integrator's adapter: each needs settings the crate does
not have, such as SKR03/SKR04 account numbers and the client header. The
[`export` module](https://docs.rs/doubleentry/latest/doubleentry/export/index.html)
rustdoc maps every field class of these formats to a row field or an adapter
setting. See also [GoBD](@/docs/assurance/gobd.md).

## Limits

- No file is written: no CSV, XML, DATEV or SAF-T.
- Account, currency and seal rows describe their records but are not re-hashed
  by `verify`; policy, period and clearing records are leaf hashes only.
- An erased memo is gone from the export too; its commitment stays.
- Period balances are not rows: run `trial_balance` or `statement`.
