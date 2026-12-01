//! Read-only recovery queries: posting turnover recomputed from the tables
//! and its check against the maintained balances, as SQL an operator runs
//! after a restore with nothing but `SELECT`.
//!
//! Amounts are stored as 16-byte big-endian two's-complement integers at the
//! ledger scale `P` (`meta.amount_scale`); side `0` is debit, layer `0` is
//! settled. PostgreSQL decodes them into `numeric` exactly. SQLite has no
//! 128-bit integer: a value or a total outside 64 bits makes the query fail
//! with "integer overflow" — it never rounds.

#[cfg(feature = "postgres")]
use super::Postgres;
#[cfg(feature = "sqlite")]
use super::Sqlite;
#[cfg(feature = "postgres")]
use super::grants::identifier;
use super::{Dialect, SqlStore};
#[cfg(feature = "postgres")]
use crate::store::StoreError;

/// 2⁶⁴, the weight of the high half of an amount.
const TWO_64: &str = "18446744073709551616";

/// A dialect's text for the two queries.
#[derive(Clone, Copy)]
enum Flavour {
    Postgres,
    Sqlite,
}

impl Flavour {
    /// The decoded amounts of `table` (`handle, currency, layer` plus
    /// `columns`, each an amount column), as a subquery yielding the same
    /// names.
    fn decoded(self, s: &str, table: &str, keys: &str, columns: &[&str]) -> String {
        match self {
            Self::Postgres => {
                let decoded: Vec<String> = columns
                    .iter()
                    .map(|column| {
                        let half = |from| {
                            format!("('x' || encode(substr({column}, {from}, 8), 'hex'))::bit(64)::bigint::numeric")
                        };
                        format!(
                            "{} * {TWO_64}\n      + {}\n      + CASE WHEN get_byte({column}, 8) >= 128 THEN {TWO_64} ELSE 0 END AS {column}",
                            half(1),
                            half(9)
                        )
                    })
                    .collect();
                format!(
                    "SELECT {keys},\n    {}\n  FROM {s}{table}",
                    decoded.join(",\n    ")
                )
            }
            Self::Sqlite => {
                // The low half from its sixteen hex digits; the high half
                // must be the low half's sign extension.
                let low = |column: &str| {
                    (1..=16u8)
                        .zip((0..=60u8).rev().step_by(4))
                        .map(|(digit, shift)| {
                            format!(
                                "((instr('0123456789ABCDEF', substr(hex(substr({column}, 9, 8)), {digit}, 1)) - 1) << {shift})"
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                };
                let inner: Vec<String> = columns
                    .iter()
                    .map(|column| {
                        format!(
                            "{} AS {column}_low, hex(substr({column}, 1, 8)) AS {column}_high",
                            low(column)
                        )
                    })
                    .collect();
                let outer: Vec<String> = columns
                    .iter()
                    .map(|column| {
                        format!(
                            "CASE WHEN {column}_high = CASE WHEN {column}_low < 0 THEN 'FFFFFFFFFFFFFFFF' ELSE '0000000000000000' END \
                             THEN {column}_low ELSE abs(-9223372036854775807 - 1) END AS {column}"
                        )
                    })
                    .collect();
                format!(
                    "SELECT {keys}, {} FROM (SELECT {keys}, {} FROM {s}{table})",
                    outer.join(", "),
                    inner.join(", ")
                )
            }
        }
    }

    /// The posting turnover per balance key.
    fn turnover(self, s: &str) -> String {
        let postings = self.decoded(s, "postings", "handle, currency, layer, side", &["amount"]);
        format!(
            "SELECT handle, currency, layer,\n  \
             SUM(CASE WHEN side = 0 THEN amount ELSE 0 END) AS debit_units,\n  \
             SUM(CASE WHEN side = 1 THEN amount ELSE 0 END) AS credit_units,\n  \
             COUNT(*) AS postings\n\
             FROM ({postings}) AS d\n\
             GROUP BY handle, currency, layer"
        )
    }

    fn order(self) -> &'static str {
        match self {
            Self::Postgres => "a.path COLLATE \"C\"",
            Self::Sqlite => "a.path",
        }
    }

    fn turnover_query(self, s: &str) -> String {
        format!(
            "-- doubleentry/4: posting turnover per account, currency and layer (read-only)\n\
             SELECT a.path, t.currency,\n  \
             CASE t.layer WHEN 0 THEN 'settled' ELSE 'pending' END AS layer,\n  \
             t.debit_units, t.credit_units, t.postings,\n  \
             (SELECT amount_scale FROM {s}meta) AS scale\n\
             FROM ({}) AS t\n\
             JOIN {s}accounts a ON a.handle = t.handle\n\
             ORDER BY {}, t.currency, t.layer",
            self.turnover(s),
            self.order()
        )
    }

    fn balance_check_query(self, s: &str) -> String {
        let maintained = self.decoded(
            s,
            "balances",
            "handle, currency, layer, postings",
            &["debit", "credit"],
        );
        format!(
            "-- doubleentry/4: balances that differ from their posting turnover (read-only; no rows: all agree)\n\
             SELECT a.path, COALESCE(t.currency, m.currency) AS currency,\n  \
             CASE COALESCE(t.layer, m.layer) WHEN 0 THEN 'settled' ELSE 'pending' END AS layer,\n  \
             t.debit_units AS posted_debit_units, m.debit AS balance_debit_units,\n  \
             t.credit_units AS posted_credit_units, m.credit AS balance_credit_units,\n  \
             t.postings AS posted_postings, m.postings AS balance_postings\n\
             FROM ({}) AS t\n\
             FULL JOIN ({maintained}) AS m\n  \
             ON m.handle = t.handle AND m.currency = t.currency AND m.layer = t.layer\n\
             JOIN {s}accounts a ON a.handle = COALESCE(t.handle, m.handle)\n\
             WHERE t.debit_units IS DISTINCT FROM m.debit\n   \
             OR t.credit_units IS DISTINCT FROM m.credit\n   \
             OR t.postings IS DISTINCT FROM m.postings\n\
             ORDER BY {}, 2, 3",
            self.turnover(s),
            self.order()
        )
    }
}

/// The schema qualifier of a PostgreSQL schema name, checked.
#[cfg(feature = "postgres")]
fn qualified(schema: &str) -> Result<String, StoreError> {
    if !identifier(schema) {
        return Err(StoreError::invalid_schema_name(schema));
    }
    Ok(format!("\"{schema}\"."))
}

#[cfg(feature = "postgres")]
impl Postgres {
    /// The read-only query that recomputes posting turnover in `schema`:
    /// one row per (account path, currency, layer `settled`/`pending`) with
    /// `debit_units`, `credit_units` (exact `numeric`, at the ledger scale),
    /// `postings` and `scale` (the decimal is `units / 10^scale`), in path
    /// order. Pure: nothing connects.
    ///
    /// # Errors
    ///
    /// `InvalidSchemaName` for a name that is not
    /// `[A-Za-z_][A-Za-z0-9_]{0,62}`.
    pub fn turnover_query(schema: &str) -> Result<String, StoreError> {
        Ok(Flavour::Postgres.turnover_query(&qualified(schema)?))
    }

    /// The read-only query that returns every balance in `schema` whose
    /// maintained totals or posting count differ from its postings; no
    /// rows when they all agree.
    ///
    /// # Errors
    ///
    /// `InvalidSchemaName` for a name that is not
    /// `[A-Za-z_][A-Za-z0-9_]{0,62}`.
    pub fn balance_check_query(schema: &str) -> Result<String, StoreError> {
        Ok(Flavour::Postgres.balance_check_query(&qualified(schema)?))
    }
}

#[cfg(feature = "sqlite")]
impl Sqlite {
    /// [`Postgres::turnover_query`] for a SQLite file. Totals are 64-bit
    /// integers; one that does not fit fails the query ("integer
    /// overflow"), never a rounded total.
    #[must_use]
    pub fn turnover_query() -> String {
        Flavour::Sqlite.turnover_query("")
    }

    /// [`Postgres::balance_check_query`] for a SQLite file.
    #[must_use]
    pub fn balance_check_query() -> String {
        Flavour::Sqlite.balance_check_query("")
    }
}

impl<D: Dialect, const P: u8> SqlStore<D, P> {
    /// The turnover query for this store's database and schema.
    #[must_use]
    pub fn turnover_query(&self) -> String {
        self.flavour().turnover_query(&self.inner.sql.qualifier)
    }

    /// The balance check query for this store's database and schema.
    #[must_use]
    pub fn balance_check_query(&self) -> String {
        self.flavour()
            .balance_check_query(&self.inner.sql.qualifier)
    }

    /// PostgreSQL stores bytes as `BYTEA`, SQLite as `BLOB`.
    fn flavour(&self) -> Flavour {
        if D::TOKENS.bytes == "BYTEA" {
            Flavour::Postgres
        } else {
            Flavour::Sqlite
        }
    }
}
