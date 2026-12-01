//! A store wrapper that counts calls per read and can rewrite the answers
//! of `period_entries`, the leaves it hands out and the nodes it reads —
//! the read-cost and tampering tests of the export and the bookings read.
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

/// Rewrites a leaf the store hands out (period entries, account records,
/// leaf reads).
pub type LeafTamper = fn(Leaf) -> Leaf;

/// Rewrites a stored node by id.
pub type NodeTamper = fn(u64, Hash) -> Hash;

/// `inner`, counting each read by name.
#[derive(Clone)]
pub struct Counting<S> {
    pub inner: S,
    calls: Arc<Mutex<BTreeMap<&'static str, u64>>>,
    /// Entries returned by `period_entries`, summed over pages.
    entries: Arc<Mutex<u64>>,
    /// Node ids asked for, summed over calls.
    node_ids: Arc<Mutex<u64>>,
    tamper: Option<Tamper>,
    leaf_tamper: Option<LeafTamper>,
    node_tamper: Option<NodeTamper>,
}

impl<S> Counting<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            calls: Arc::default(),
            entries: Arc::default(),
            node_ids: Arc::default(),
            tamper: None,
            leaf_tamper: None,
            node_tamper: None,
        }
    }

    /// Rewrites every leaf handed out.
    pub fn leaves(mut self, tamper: LeafTamper) -> Self {
        self.leaf_tamper = Some(tamper);
        self
    }

    /// Rewrites every node read.
    pub fn nodes(mut self, tamper: NodeTamper) -> Self {
        self.node_tamper = Some(tamper);
        self
    }

    /// The node ids asked for since the last reset.
    pub fn node_ids(&self) -> u64 {
        *self.node_ids.lock().unwrap()
    }

    fn leaf(&self, leaf: Leaf) -> Leaf {
        self.leaf_tamper.map_or(leaf.clone(), |tamper| tamper(leaf))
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
        *self.node_ids.lock().unwrap() = 0;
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
        let mut page = self.inner.read_leaves(read).await?;
        page.items = page.items.into_iter().map(|leaf| self.leaf(leaf)).collect();
        Ok(page)
    }
    async fn read_nodes(&self, ids: &[u64]) -> Result<Vec<Hash>, StoreError> {
        self.count("read_nodes");
        *self.node_ids.lock().unwrap() += ids.len() as u64;
        let hashes = self.inner.read_nodes(ids).await?;
        Ok(match self.node_tamper {
            Some(tamper) => ids
                .iter()
                .zip(hashes)
                .map(|(id, hash)| tamper(*id, hash))
                .collect(),
            None => hashes,
        })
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
        let mut page = self.inner.account_records(handle, page).await?;
        page.items = page.items.into_iter().map(|leaf| self.leaf(leaf)).collect();
        Ok(page)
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
        for item in &mut page.items {
            item.leaf = self.leaf(item.leaf.clone());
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
