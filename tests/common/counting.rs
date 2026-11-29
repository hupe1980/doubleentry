//! A store wrapper that counts calls per read and can rewrite the answers
//! of `period_entries` — the read-cost and tampering tests of the export
//! and the bookings read.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use doubleentry::store::*;
use doubleentry::{
    AccountHandle, AccountRef, Balance, Currency, EntryId, HoldCursor, Layer, Page, PageRead,
    PeriodId, Rejection, log::Hash, record::Genesis, store::BalanceKey,
};

/// Rewrites one `period_entries` page.
pub type Tamper = fn(Page<PeriodEntry, Position>) -> Page<PeriodEntry, Position>;

/// `inner`, counting each read by name.
#[derive(Clone)]
pub struct Counting<S> {
    pub inner: S,
    calls: Arc<Mutex<BTreeMap<&'static str, u64>>>,
    /// Entries returned by `period_entries`, summed over pages.
    entries: Arc<Mutex<u64>>,
    tamper: Option<Tamper>,
}

impl<S> Counting<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            calls: Arc::default(),
            entries: Arc::default(),
            tamper: None,
        }
    }

    pub fn tampered(inner: S, tamper: Tamper) -> Self {
        Self {
            tamper: Some(tamper),
            ..Self::new(inner)
        }
    }

    /// The calls of `read` since the last reset.
    pub fn calls(&self, read: &str) -> u64 {
        self.calls.lock().unwrap().get(read).copied().unwrap_or(0)
    }

    /// Every read call since the last reset.
    pub fn total(&self) -> u64 {
        self.calls.lock().unwrap().values().sum()
    }

    /// The entries `period_entries` returned since the last reset.
    pub fn entries(&self) -> u64 {
        *self.entries.lock().unwrap()
    }

    pub fn reset(&self) {
        self.calls.lock().unwrap().clear();
        *self.entries.lock().unwrap() = 0;
    }

    fn count(&self, read: &'static str) {
        *self.calls.lock().unwrap().entry(read).or_default() += 1;
    }
}

impl<S: Store<2>> Store<2> for Counting<S> {
    async fn create(&self, genesis: &Genesis) -> Result<LedgerInfo, StoreError> {
        self.inner.create(genesis).await
    }
    async fn open(&self) -> Result<LedgerInfo, StoreError> {
        self.inner.open().await
    }
    async fn write(&self, op: &Op<2>) -> Result<Result<Done<2>, Rejection>, StoreError> {
        self.inner.write(op).await
    }
    async fn size(&self) -> Result<u64, StoreError> {
        self.inner.size().await
    }
    async fn read_leaves(&self, read: &LeafRead) -> Result<Page<Leaf, Position>, StoreError> {
        self.count("read_leaves");
        self.inner.read_leaves(read).await
    }
    async fn read_nodes(&self, ids: &[u64]) -> Result<Vec<Hash>, StoreError> {
        self.count("read_nodes");
        self.inner.read_nodes(ids).await
    }
    async fn seals(&self, through: Option<u64>) -> Result<Vec<SealRow>, StoreError> {
        self.count("seals");
        self.inner.seals(through).await
    }
    async fn accounts(&self, refs: &[AccountRef]) -> Result<Vec<Option<AccountRow>>, StoreError> {
        self.count("accounts");
        self.inner.accounts(refs).await
    }
    async fn account_records(
        &self,
        handle: AccountHandle,
        page: PageRead<Position>,
    ) -> Result<Page<Leaf, Position>, StoreError> {
        self.count("account_records");
        self.inner.account_records(handle, page).await
    }
    async fn entry(
        &self,
        by: EntryRef<'_>,
        through: Option<u64>,
    ) -> Result<Option<StoredEntry>, StoreError> {
        self.count("entry");
        self.inner.entry(by, through).await
    }
    async fn holds(&self, read: &HoldRead) -> Result<Page<HoldRow<2>, HoldCursor>, StoreError> {
        self.count("holds");
        self.inner.holds(read).await
    }
    async fn clearings(
        &self,
        key: BalanceKey,
        page: PageRead<Position>,
    ) -> Result<Page<Leaf, Position>, StoreError> {
        self.count("clearings");
        self.inner.clearings(key, page).await
    }
    async fn projection(&self, read: &ProjectionRead) -> Result<ProjectionPage<2>, StoreError> {
        self.count("projection");
        self.inner.projection(read).await
    }
    async fn seal_nodes(
        &self,
        period: &PeriodId,
        currency: Currency,
        layer: Layer,
        ids: &[(u32, u32)],
    ) -> Result<Option<Vec<Option<Hash>>>, StoreError> {
        self.count("seal_nodes");
        self.inner.seal_nodes(period, currency, layer, ids).await
    }
    async fn balances(
        &self,
        read: &BalanceRead,
    ) -> Result<Page<(BalanceKey, Balance), BalanceKey>, StoreError> {
        self.count("balances");
        self.inner.balances(read).await
    }
    async fn postings(
        &self,
        read: &PostingRead,
    ) -> Result<Page<PostingLine<2>, PostingCursor>, StoreError> {
        self.count("postings");
        self.inner.postings(read).await
    }
    async fn period_entries(
        &self,
        read: &PeriodEntryRead,
    ) -> Result<Page<PeriodEntry, Position>, StoreError> {
        self.count("period_entries");
        let mut page = self.inner.period_entries(read).await?;
        if let Some(tamper) = self.tamper {
            page = tamper(page);
        }
        *self.entries.lock().unwrap() += page.items.len() as u64;
        Ok(page)
    }
    async fn memo(&self, id: EntryId) -> Result<Option<Memo>, StoreError> {
        self.count("memo");
        self.inner.memo(id).await
    }
    async fn erase_memo(&self, id: EntryId) -> Result<Erasure, StoreError> {
        self.inner.erase_memo(id).await
    }
}
