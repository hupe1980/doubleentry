//! [`BookingPages`]: a [`Ledger`]'s bookings of one period, page by page.

use super::Ledger;
use crate::error::Error;
use crate::export::{Booking, BookingReader};
use crate::store::Store;

/// The bookings of one period ([`Ledger::bookings`]), a page at a time,
/// pinned to the head they were opened at while the ledger grows.
#[derive(Debug)]
pub struct BookingPages<'a, S, const P: u8 = 2> {
    ledger: &'a Ledger<S, P>,
    reader: BookingReader,
    done: bool,
}

impl<'a, S: Store<P>, const P: u8> BookingPages<'a, S, P> {
    pub(crate) const fn new(ledger: &'a Ledger<S, P>, reader: BookingReader) -> Self {
        Self {
            ledger,
            reader,
            done: false,
        }
    }

    /// Whether the period was sealed at the head the read is pinned to.
    /// Only then is the read complete: the last page checks that the
    /// entries returned are exactly the ones the seal commits to. An open
    /// period can still grow, so its read proves each booking but not
    /// that none is missing — build a final batch from a sealed period.
    #[must_use]
    pub const fn is_sealed(&self) -> bool {
        self.reader.is_sealed()
    }

    /// The next page of at most `limit` bookings (`limit` is clamped to
    /// `1..=1000`); `None` once every booking was read.
    ///
    /// # Errors
    ///
    /// [`Error::Integrity`] for a store answer the period cannot hold, a
    /// leaf not included under the head, or — on the last page of a sealed
    /// period — entries that differ from the seal's (`PeriodMismatch`);
    /// discard the pages read so far. [`Error::Backend`].
    pub async fn next_page(&mut self, limit: u32) -> Result<Option<Vec<Booking>>, Error> {
        if self.done {
            return Ok(None);
        }
        let (bookings, more) = self
            .ledger
            .reads()
            .bookings_page(&mut self.reader, limit)
            .await?;
        self.done = !more;
        Ok((!bookings.is_empty()).then_some(bookings))
    }
}
