//! The bookings of one period: the export's entry rows, from the store's
//! period index instead of the whole log. Each answer is checked, every
//! leaf is proven under the head (by the façade), and a sealed period's
//! entries must rebuild its seal's count and root.

use std::collections::BTreeSet;

use time::Date;

use super::{Booking, Context};
use crate::core::MemoPlain;
use crate::error::{Error, IntegrityError, IntegrityKind};
use crate::log::{Hash, RootBuilder, TreeHead, leaf_hash};
use crate::model::{AccountEvent, AccountHandle, CurrencyDeclaration, LedgerId, PeriodId, Record};
use crate::store::{Memo, PeriodEntry};

/// What a bookings read has learned: the period, the currencies below the
/// bound and the accounts its entries touched so far.
#[derive(Debug, Clone)]
pub(crate) struct BookingReader {
    context: Context,
    period: PeriodId,
    start: Date,
    end: Date,
    /// The head the read is pinned to; its size is the bound.
    head: TreeHead,
    /// The seal's (entry count, entries root) when the period is sealed
    /// below the bound.
    seal: Option<(u64, Hash)>,
    /// The entries returned so far, as the seal commits to them.
    entries: RootBuilder,
    /// The last position returned.
    last: Option<u64>,
    loaded: BTreeSet<AccountHandle>,
}

impl BookingReader {
    /// A read of period `period` (`start..=end`) under `head`, with the
    /// commitment of its seal when it is sealed below the head.
    pub(crate) fn new(
        ledger: LedgerId,
        period: PeriodId,
        start: Date,
        end: Date,
        head: TreeHead,
        seal: Option<(u64, Hash)>,
    ) -> Self {
        let mut context = Context {
            ledger: Some(ledger),
            ..Context::default()
        };
        context.periods.insert(start, (period.clone(), end));
        Self {
            context,
            period,
            start,
            end,
            head,
            seal,
            entries: RootBuilder::default(),
            last: None,
            loaded: BTreeSet::new(),
        }
    }

    /// The period read.
    pub(crate) const fn period(&self) -> &PeriodId {
        &self.period
    }

    /// The bound: only records below it.
    pub(crate) const fn bound(&self) -> u64 {
        self.head.size
    }

    /// The head the read is pinned to.
    pub(crate) const fn head(&self) -> TreeHead {
        self.head
    }

    /// Whether the period is sealed below the bound.
    pub(crate) const fn is_sealed(&self) -> bool {
        self.seal.is_some()
    }

    /// After the last page: a sealed period's entries must be exactly the
    /// ones its seal commits to.
    ///
    /// # Errors
    ///
    /// [`Error::Integrity`] ([`IntegrityKind::PeriodMismatch`]) otherwise.
    pub(crate) fn finish(&self) -> Result<(), Error> {
        match self.seal {
            Some((count, root)) if count != self.entries.count() || root != self.entries.root() => {
                Err(IntegrityError::new(IntegrityKind::PeriodMismatch, self.last).into())
            }
            _ => Ok(()),
        }
    }

    /// The last position returned, the cursor of the next page.
    pub(crate) const fn last(&self) -> Option<u64> {
        self.last
    }

    /// Takes in a currency declaration below the bound, in log order.
    pub(crate) fn currency(&mut self, declaration: &CurrencyDeclaration) {
        self.context
            .currencies
            .entry(declaration.code)
            .or_default()
            .push((declaration.effective, declaration.exponent));
    }

    /// The accounts `record` posts to whose records are not loaded yet.
    pub(crate) fn missing_accounts<const P: u8>(&self, record: &Record<P>) -> Vec<AccountHandle> {
        let Record::Entry(entry) = record else {
            return Vec::new();
        };
        let handles: BTreeSet<AccountHandle> = entry
            .parts()
            .postings
            .iter()
            .map(|posting| posting.handle)
            .collect();
        handles
            .into_iter()
            .filter(|handle| !self.loaded.contains(handle))
            .collect()
    }

    /// Takes in one account's records (below the bound, in log order).
    pub(crate) fn account(&mut self, handle: AccountHandle, events: &[AccountEvent]) {
        for event in events {
            self.context.accounts.feed(event);
        }
        self.loaded.insert(handle);
    }

    /// The booking of one store answer, verified: an entry booked in the
    /// period, after the last one returned and below the bound, its memo
    /// consistent with its commitment.
    ///
    /// # Errors
    ///
    /// [`Error::Integrity`] at the answer's position for anything else.
    pub(crate) fn booking<const P: u8>(&mut self, found: &PeriodEntry) -> Result<Booking, Error> {
        let position = found.leaf.position;
        let broken = |kind| Error::from(IntegrityError::new(kind, Some(position)));
        let record = found.leaf.record::<P>()?;
        let Record::Entry(entry) = &record else {
            return Err(broken(IntegrityKind::ReplayMismatch));
        };
        let booking = entry.parts().booking_date;
        let in_order = self.last.is_none_or(|last| position > last) && position < self.bound();
        if !in_order || booking < self.start || booking > self.end {
            return Err(broken(IntegrityKind::ReplayMismatch));
        }
        let memo = match (&found.memo, entry.parts().memo) {
            (Memo::None, None) | (Memo::Erased, Some(_)) => None,
            (Memo::Kept { text, salt }, Some(commitment))
                if crate::model::MemoCommitment::compute(salt, text) == commitment =>
            {
                Some(MemoPlain {
                    salt: *salt,
                    text: text.clone(),
                })
            }
            _ => return Err(broken(IntegrityKind::ReplayMismatch)),
        };
        let mut rows = Vec::new();
        self.context
            .entry(position, &record, entry, memo.as_ref(), &mut rows)
            .ok_or_else(|| broken(IntegrityKind::ReplayMismatch))?;
        let booking =
            Booking::from_rows(rows).ok_or_else(|| broken(IntegrityKind::ReplayMismatch))?;
        self.entries.push(leaf_hash(&found.leaf.bytes));
        if let Some((count, _)) = self.seal
            && self.entries.count() > count
        {
            return Err(broken(IntegrityKind::PeriodMismatch));
        }
        self.last = Some(position);
        Ok(booking)
    }
}
