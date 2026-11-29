//! The recovery queries the backup page shows are the ones the crate
//! generates (`Postgres::turnover_query`, `Postgres::balance_check_query`). The site is not part of the published
//! crate: the check is skipped where the page is absent.
#![cfg(feature = "postgres")]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use doubleentry::store::Postgres;

/// The block after `marker` on the page, or — with `DOUBLEENTRY_BLESS` set —
/// the page rewritten with `generated` there.
fn check(page_path: &str, marker: &str, generated: &str) {
    let Ok(page) = std::fs::read_to_string(page_path) else {
        return;
    };
    let open = format!("<!-- {marker} -->\n```sql\n");
    let start = page.find(&open).unwrap() + open.len();
    let end = start + page[start..].find("```").unwrap();
    if std::env::var_os("DOUBLEENTRY_BLESS").is_some() {
        std::fs::write(
            page_path,
            format!("{}{generated}{}", &page[..start], &page[end..]),
        )
        .unwrap();
        return;
    }
    assert_eq!(
        &page[start..end],
        generated,
        "run with DOUBLEENTRY_BLESS=1 to update the {marker} block"
    );
}

#[test]
fn the_documented_recovery_queries_are_the_generated_ones() {
    let path = format!(
        "{}/site/content/docs/operating/backup-and-restore.md",
        env!("CARGO_MANIFEST_DIR")
    );
    check(
        &path,
        "turnover-query",
        &format!("{}\n", Postgres::turnover_query("ledger").unwrap()),
    );
    check(
        &path,
        "balance-check-query",
        &format!("{}\n", Postgres::balance_check_query("ledger").unwrap()),
    );
}
