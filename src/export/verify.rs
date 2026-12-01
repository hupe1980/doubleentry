//! Checking an export without trusting the exporter: every record rebuilt
//! from its rows to its leaf hash, every row re-derived from the records by
//! the exporter itself, every seal matched against its period's entries,
//! and the root rebuilt from the leaf rows.

use std::collections::BTreeMap;

use super::Exporter;
use super::rows::{DocumentRow, EntryRow, ExportRow, HoldKind, PostingRow, RateRow, SealTotalRow};
use crate::core::MemoPlain;
use crate::log::{Hash, RootBuilder, TreeHead, root_of};
use crate::model::{
    AccountEvent, Amount, Balance, CurrencyDeclaration, Document, EntryParts, EntryRecord, Genesis,
    HoldAction, MemoCommitment, PeriodDefinition, PeriodId, PostAmount, PostingRecord, Rate,
    Record, RecordKind, Seal, SealParts, TreeHeadEntry,
};

/// Why export rows do not verify against a head.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The rows are not an export: out of order, incomplete, or holding a
    /// value no record can have.
    #[error("the rows of position {position} are malformed: {reason}")]
    Malformed {
        /// The position of the record the rows describe.
        position: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A record's rows rebuild to another leaf hash than its leaf row's.
    #[error("the record at position {position} does not rebuild to its leaf hash")]
    RecordMismatch {
        /// The record's position.
        position: u64,
    },
    /// A memo's text and salt do not commit to the entry's commitment.
    #[error("the memo of the entry at position {position} does not match its commitment")]
    MemoMismatch {
        /// The entry's position.
        position: u64,
    },
    /// A row differs from the one the log derives: an account path, kind
    /// or class, an exponent, a pair, a period, an entry id or a total that
    /// is not the log's.
    #[error("a row of position {position} differs from what the log derives")]
    RowMismatch {
        /// The record's position.
        position: u64,
    },
    /// A sealed period's entries in the rows are not the ones its seal
    /// commits to.
    #[error("the seal at position {position} commits to other entries than the rows hold")]
    SealIncomplete {
        /// The seal's position.
        position: u64,
    },
    /// The leaf rows do not rebuild the head: another size or root.
    #[error("the leaf rows do not rebuild the head of size {size}")]
    RootMismatch {
        /// The head's size.
        size: u64,
    },
}

/// `units / 10^(P − exponent)`: an amount at scale `P` in minor units of a
/// currency's exponent; `None` unless exact.
pub(crate) fn to_minor<const P: u8>(units: i128, exponent: u8) -> Option<i128> {
    let factor = 10i128.checked_pow(u32::from(P.checked_sub(exponent)?))?;
    (units.checked_rem(factor)? == 0).then(|| units.checked_div(factor))?
}

/// `minor × 10^(P − exponent)`: minor units of a currency's exponent as an
/// amount at scale `P`; `None` when it does not fit.
pub(crate) fn from_minor<const P: u8>(minor: i128, exponent: u8) -> Option<Amount<P>> {
    let factor = 10i128.checked_pow(u32::from(P.checked_sub(exponent)?))?;
    Amount::from_minor(minor.checked_mul(factor)?).ok()
}

/// The exponent a partial post amount is written in: that of the entry's
/// first posting row; the ledger scale `P` without postings.
pub(crate) fn post_exponent<const P: u8>(postings: &[PostingRow]) -> u8 {
    postings.first().map_or(P, |row| row.exponent)
}

/// The entry record an entry's rows describe.
fn record<const P: u8>(
    entry: &EntryRow,
    postings: &[PostingRow],
    documents: &[DocumentRow],
    rates: &[RateRow],
) -> Result<EntryRecord<P>, VerifyError> {
    let malformed = |reason| VerifyError::Malformed {
        position: entry.position,
        reason,
    };
    let counted = postings.len() == usize::from(entry.posting_count)
        && documents.len() == usize::from(entry.document_count)
        && rates.len() == usize::from(entry.rate_count);
    if !counted {
        return Err(malformed("the child rows do not match the entry's counts"));
    }
    let in_order = (0u16..).zip(postings).all(|(i, row)| row.index == i)
        && (0u16..).zip(documents).all(|(i, row)| row.ordinal == i)
        && (0u16..).zip(rates).all(|(i, row)| row.ordinal == i);
    if !in_order {
        return Err(malformed("the child rows are not numbered in order"));
    }
    let post_exponent = post_exponent::<P>(postings);
    let postings = postings
        .iter()
        .map(|row| {
            Ok(PostingRecord {
                handle: row.account,
                side: row.side,
                amount: from_minor(row.minor_units, row.exponent)
                    .ok_or_else(|| malformed("a posting amount does not fit the scale"))?,
                currency: row.currency,
                layer: row.layer,
                dimensions: row.dimensions.clone(),
            })
        })
        .collect::<Result<Vec<_>, VerifyError>>()?;
    let documents = documents
        .iter()
        .map(|row| {
            let document = Document::new(row.doc_type.clone(), row.reference.clone())
                .map_err(|_| malformed("a document reference is invalid"))?;
            let document = match row.date {
                Some(date) => document.dated(date),
                None => document,
            };
            Ok(match row.sha256 {
                Some(digest) => document.with_sha256(digest),
                None => document,
            })
        })
        .collect::<Result<Vec<_>, VerifyError>>()?;
    let rates = rates
        .iter()
        .map(|row| {
            Rate::new(row.base, row.quote, row.mantissa, row.exponent)
                .map_err(|_| malformed("a rate is invalid"))
        })
        .collect::<Result<Vec<_>, VerifyError>>()?;
    let hold = match (entry.hold_action, entry.hold_target) {
        (None, None) => None,
        (Some(HoldKind::Open), None) => Some(HoldAction::Open {
            expires: entry.hold_expires,
        }),
        (Some(HoldKind::Post), Some(hold)) => Some(HoldAction::Post {
            hold,
            amount: match entry.post_amount_minor {
                None => PostAmount::Full,
                Some(minor) => PostAmount::Partial(
                    from_minor(minor, post_exponent)
                        .ok_or_else(|| malformed("a post amount does not fit the scale"))?,
                ),
            },
        }),
        (Some(HoldKind::Void), Some(hold)) => Some(HoldAction::Void { hold }),
        (Some(HoldKind::Expire), Some(hold)) => Some(HoldAction::Expire { hold }),
        _ => return Err(malformed("the hold columns contradict each other")),
    };
    EntryRecord::new(EntryParts {
        key: entry.key.clone(),
        booking_date: entry.booking_date,
        value_date: entry.value_date,
        captured_at: entry.captured_at,
        kind: entry.kind.clone(),
        memo: entry.memo_commitment,
        documents,
        postings,
        reverses: entry.reverses,
        hold,
        rates,
    })
    .map_err(|_| malformed("the entry is not a valid record"))
}

/// The canonical leaf bytes (`0x06 ‖ canonical(entry)`) an entry's rows
/// describe — the bytes whose RFC 6962 leaf hash is the entry's.
///
/// Posting amounts are rebuilt as `minor_units × 10^(P − exponent)`;
/// documents and rates in their ordinal order.
///
/// # Errors
///
/// [`VerifyError::Malformed`] when the rows are incomplete, out of order or
/// hold a value no entry record can have.
pub fn rebuild_entry<const P: u8>(
    entry: &EntryRow,
    postings: &[PostingRow],
    documents: &[DocumentRow],
    rates: &[RateRow],
) -> Result<Vec<u8>, VerifyError> {
    Ok(Record::Entry(record::<P>(entry, postings, documents, rates)?).to_leaf_bytes())
}

/// Checks export rows against the head they were pinned to, trusting
/// nothing the exporter computed: every record with rows is rebuilt from
/// them to its leaf hash, every row must be the one the [`Exporter`]
/// derives from the rebuilt records (paths, kinds, classes, exponents,
/// pairs, periods, entry ids, seal totals), every memo present must
/// re-commit, every seal must come with exactly the entries it commits to,
/// and the leaf rows must rebuild `head`'s root.
///
/// A scoped export verifies the same way: its leaf and master-data rows
/// are always complete.
///
/// ```
/// use doubleentry::export::{ExportScope, verify};
/// use doubleentry::prelude::*;
///
/// let mut books = Journal::new(LedgerId::new("example.com/acme")?);
/// books.declare_currency(EUR, 2, date!("2026-01-01"))?;
/// books.open("Assets:Bank", AccountKind::Asset, date!("2026-01-01"))?;
/// books.open("Income:Sales", AccountKind::Income, date!("2026-01-01"))?;
/// books.define_months(2026, 3..=3)?;
/// books.record(
///     Entry::new("sale-1", date!("2026-03-15"))
///         .debit("Assets:Bank", amount!("1190.00"), EUR)
///         .credit("Income:Sales", amount!("1190.00"), EUR)
///         .memo("first sale"),
/// )?;
/// let head = books.head();
/// let rows = books.export(ExportScope::All, Some(head))?.collect::<Result<Vec<_>>>()?;
/// verify(rows, &head)?; // a ledger of scale P = 2; else verify_with_precision::<P>
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// The first [`VerifyError`] found.
pub fn verify(
    rows: impl IntoIterator<Item = ExportRow>,
    head: &TreeHead,
) -> Result<(), VerifyError> {
    verify_with_precision::<2>(rows, head)
}

/// [`verify`] for a ledger of scale `P` other than 2.
///
/// # Errors
///
/// The first [`VerifyError`] found.
pub fn verify_with_precision<const P: u8>(
    rows: impl IntoIterator<Item = ExportRow>,
    head: &TreeHead,
) -> Result<(), VerifyError> {
    let mut checker = Checker::<P>::new();
    let mut group: Vec<ExportRow> = Vec::new();
    for row in rows {
        if matches!(row, ExportRow::Leaf(_)) && !group.is_empty() {
            checker.record(core::mem::take(&mut group))?;
        }
        group.push(row);
    }
    if !group.is_empty() {
        checker.record(group)?;
    }
    if u64::try_from(checker.leaves.len()).ok() != Some(head.size)
        || root_of(&checker.leaves) != head.root
    {
        return Err(VerifyError::RootMismatch { size: head.size });
    }
    Ok(())
}

/// What `verify` has learned from the rows so far.
struct Checker<const P: u8> {
    /// Every leaf hash, by position.
    leaves: Vec<Hash>,
    /// The exporter, fed the records rebuilt from the rows.
    exporter: Exporter<P>,
    /// The entries the rows hold, per period, as a seal commits to them.
    periods: BTreeMap<PeriodId, RootBuilder>,
}

impl<const P: u8> Checker<P> {
    fn new() -> Self {
        Self {
            leaves: Vec::new(),
            exporter: Exporter::all(),
            periods: BTreeMap::new(),
        }
    }

    /// Checks one record's rows: its leaf row, then its own rows.
    fn record(&mut self, group: Vec<ExportRow>) -> Result<(), VerifyError> {
        let mut rows = group.into_iter();
        let Some(ExportRow::Leaf(leaf)) = rows.next() else {
            return Err(VerifyError::Malformed {
                position: 0,
                reason: "a row before the first leaf row",
            });
        };
        let position = leaf.position;
        let malformed = |reason| VerifyError::Malformed { position, reason };
        if usize::try_from(position).ok() != Some(self.leaves.len()) {
            return Err(malformed("a leaf row out of order"));
        }
        self.leaves.push(leaf.leaf_hash);
        let own: Vec<ExportRow> = rows.collect();
        if own.is_empty() {
            // Entries and seals outside the scope, policies and clearings
            // have their leaf row only.
            let skippable = matches!(
                leaf.kind,
                RecordKind::Entry | RecordKind::Seal | RecordKind::Policy | RecordKind::Clearing
            );
            return if skippable && self.exporter.skip(position) {
                Ok(())
            } else {
                Err(malformed("a record without its rows"))
            };
        }
        let (record, memo) = rebuild::<P>(&own, position)?;
        if record.kind() != leaf.kind || record.leaf_hash() != leaf.leaf_hash {
            return Err(VerifyError::RecordMismatch { position });
        }
        let mut derived = self
            .exporter
            .feed(position, &record, memo.as_ref())
            .map_err(|_| malformed("rows the records before them cannot hold"))?;
        if derived.is_empty() || derived.remove(0) != ExportRow::Leaf(leaf) || derived != own {
            return Err(VerifyError::RowMismatch { position });
        }
        match (&record, own.first()) {
            (Record::Entry(_), Some(ExportRow::Entry(entry))) => {
                self.periods
                    .entry(entry.period.clone())
                    .or_default()
                    .push(leaf.leaf_hash);
            }
            (Record::Seal(seal), _) => {
                let parts = seal.parts();
                let found = self.periods.remove(&parts.period).unwrap_or_default();
                if (found.count(), found.root()) != (parts.entry_count, parts.entries_root) {
                    return Err(VerifyError::SealIncomplete { position });
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// The record a group of rows (without its leaf row) describes, with the
/// memo plaintext of an entry whose text and salt are present.
fn rebuild<const P: u8>(
    rows: &[ExportRow],
    position: u64,
) -> Result<(Record<P>, Option<MemoPlain>), VerifyError> {
    let malformed = |reason| VerifyError::Malformed { position, reason };
    let record = match rows.first() {
        Some(ExportRow::Genesis(row)) => Record::Genesis(Genesis {
            ledger: row.ledger.clone(),
        }),
        Some(ExportRow::Account(row)) => Record::Account(AccountEvent {
            action: row.action.clone(),
            effective: row.effective,
            actor: row.actor.clone(),
        }),
        Some(ExportRow::Currency(row)) => Record::Currency(CurrencyDeclaration {
            code: row.code,
            exponent: row.exponent,
            effective: row.effective,
            actor: row.actor.clone(),
        }),
        Some(ExportRow::Period(row)) => Record::Period(
            PeriodDefinition::new(row.period.clone(), row.start, row.end)
                .map_err(|_| malformed("a period ends before it starts"))?,
        ),
        Some(ExportRow::Entry(entry)) => {
            let postings: Vec<PostingRow> = rows
                .iter()
                .filter_map(|row| match row {
                    ExportRow::Posting(posting) => Some(posting.clone()),
                    _ => None,
                })
                .collect();
            let documents: Vec<DocumentRow> = rows
                .iter()
                .filter_map(|row| match row {
                    ExportRow::Document(document) => Some(document.clone()),
                    _ => None,
                })
                .collect();
            let rates: Vec<RateRow> = rows
                .iter()
                .filter_map(|row| match row {
                    ExportRow::Rate(rate) => Some(rate.clone()),
                    _ => None,
                })
                .collect();
            let record = Record::Entry(self::record::<P>(entry, &postings, &documents, &rates)?);
            let memo = match (entry.memo_commitment, &entry.memo_text, entry.memo_salt) {
                (Some(commitment), Some(text), Some(salt)) => {
                    if MemoCommitment::compute(&salt, text) != commitment {
                        return Err(VerifyError::MemoMismatch { position });
                    }
                    Some(MemoPlain {
                        salt,
                        text: text.clone(),
                    })
                }
                _ => None,
            };
            return Ok((record, memo));
        }
        Some(ExportRow::Seal(row)) => {
            let trees = rows
                .iter()
                .filter_map(|row| match row {
                    ExportRow::SealTotal(total) => Some(tree::<P>(total)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| malformed("a seal total does not fit the scale"))?;
            Record::Seal(
                Seal::new(SealParts {
                    period: row.period.clone(),
                    start: row.start,
                    end: row.end,
                    through: row.through,
                    entry_count: row.entry_count,
                    entries_root: row.entries_root,
                    accounts: row.account_count,
                    trees,
                })
                .map_err(|_| malformed("the seal is not a valid record"))?,
            )
        }
        _ => return Err(malformed("a row without its record")),
    };
    Ok((record, None))
}

/// The balance-tree head a seal-total row describes; `None` unless its
/// totals convert exactly.
fn tree<const P: u8>(row: &SealTotalRow) -> Option<TreeHeadEntry<P>> {
    let totals = Balance::from_parts(
        from_minor(row.debit_minor, row.exponent)?,
        from_minor(row.credit_minor, row.exponent)?,
        row.postings,
    )
    .ok()?;
    Some(TreeHeadEntry {
        currency: row.currency,
        layer: row.layer,
        root: row.root,
        totals,
    })
}
