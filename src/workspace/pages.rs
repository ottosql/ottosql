//! Which pages of a table are in memory, which are on their way, and which
//! to fetch next. Pure bookkeeping with no I/O, so it's easy to test.
//!
//! A page here is one fetch. With a page size picked it's the page the pager
//! counts, fetched whole and only when it's shown. With No limit, it's
//! [`PAGE_ROWS`] rows, fetched as they scroll into view.
//!
//! Memory stays flat however far you go: at most [`MAX_ROWS`] rows' worth of
//! pages are kept, and the least recently painted page goes first.

use std::collections::HashMap;
use std::ops::Range;

use crate::db::browse::Row;
use crate::db::clause::RowsView;
use crate::grid::RowState;
use crate::settings::RowLimit;

pub const PAGE_ROWS: u64 = 200;
/// 40 pages of 200 rows: 8,000 rows in memory at most.
pub const MAX_PAGES: usize = 40;
/// Larger pages are kept in fewer of them, though always two, to go back to.
const MAX_ROWS: u64 = MAX_PAGES as u64 * PAGE_ROWS;
/// Fetches in flight at once; more would only queue up at the server.
pub const MAX_IN_FLIGHT: usize = 3;

enum Slot {
    Loading,
    Ready { rows: Vec<Row>, used: u64 },
    Failed(String),
}

/// Which of a table's rows a tab shows: its filter and sort, its page size, and its page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Showing {
    pub view: RowsView,
    pub limit: RowLimit,
    pub page: u64,
}

impl Showing {
    /// The first page of a table, unsorted.
    pub fn start(limit: RowLimit) -> Self {
        Self { view: RowsView::default(), limit, page: 0 }
    }

    /// The table's rows on this page, of `total`.
    pub fn window(&self, total: u64) -> Range<u64> {
        match self.limit.0 {
            Some(size) => {
                let start = self.page.saturating_mul(size as u64).min(total);
                start..start.saturating_add(size as u64).min(total)
            }
            None => 0..total,
        }
    }

    /// How many pages `total` rows make; a table with none still has a page.
    pub fn pages(&self, total: u64) -> u64 {
        self.limit.0.map_or(1, |size| total.div_ceil(size as u64).max(1))
    }

    /// An estimated `total`, corrected by a fetch of `page`, of `page_rows` rows
    /// each, that brought back `rows`: coming back short says where the table
    /// ends, and a full page at the estimated end says it goes on.
    pub fn corrected_total(&self, total: u64, page: u64, rows: u64, page_rows: u64) -> u64 {
        let end = page * page_rows + rows;
        if rows < page_rows { end } else { total.max(end + 1) }
    }
}

pub struct PageCache {
    pages: HashMap<u64, Slot>,
    /// Bumped every [`plan`](Self::plan); a page's `used` is when it was last wanted.
    clock: u64,
    /// The rows in a page.
    rows: u64,
    /// Fetch a page either side of those on screen, ready to scroll into.
    neighbours: bool,
}

impl Default for PageCache {
    fn default() -> Self {
        Self { pages: HashMap::new(), clock: 0, rows: PAGE_ROWS, neighbours: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub pages: usize,
    pub rows: usize,
    pub loading: usize,
}

impl PageCache {
    /// For a tab's page size.
    pub fn for_limit(limit: RowLimit) -> Self {
        match limit.0 {
            Some(size) => Self { rows: size as u64, neighbours: false, ..Self::default() },
            None => Self::default(),
        }
    }

    /// The rows in a page.
    pub fn page_rows(&self) -> u64 {
        self.rows
    }

    /// Whether a page's rows are here.
    pub fn is_ready(&self, page: u64) -> bool {
        matches!(self.pages.get(&page), Some(Slot::Ready { .. }))
    }

    /// Notes that a page is on its way.
    pub fn mark_loading(&mut self, page: u64) {
        self.pages.insert(page, Slot::Loading);
    }

    /// Takes another cache's rows of the same sort, to go back to without fetching.
    pub fn absorb(&mut self, other: PageCache) {
        self.clock = self.clock.max(other.clock);
        for (page, slot) in other.pages {
            if matches!(slot, Slot::Ready { .. }) {
                self.pages.entry(page).or_insert(slot);
            }
        }
    }

    pub fn row(&self, index: u64) -> RowState<'_> {
        match self.pages.get(&(index / self.rows)) {
            Some(Slot::Ready { rows, .. }) => match rows.get((index % self.rows) as usize) {
                Some(row) => RowState::Ready(row),
                // The table shrank since it was counted.
                None => RowState::Missing,
            },
            Some(Slot::Failed(message)) => RowState::Failed(message),
            Some(Slot::Loading) | None => RowState::Loading,
        }
    }

    /// Given the rows on screen, returns the pages to start fetching now
    /// (nearest first) and marks them loading. Pages on screen come first,
    /// then, with No limit, one page either side so scrolling a little never
    /// shows a gap.
    pub fn plan(&mut self, visible: Range<u64>, total: u64) -> Vec<u64> {
        self.clock += 1;
        if total == 0 {
            return Vec::new();
        }
        let last_page = (total - 1) / self.rows;
        let first = visible.start.min(total - 1) / self.rows;
        let last = (visible.end.max(visible.start + 1).min(total) - 1) / self.rows;
        let wanted_range =
            if self.neighbours { first.saturating_sub(1)..=(last + 1).min(last_page) } else { first..=last };

        for page in wanted_range.clone() {
            if let Some(Slot::Ready { used, .. }) = self.pages.get_mut(&page) {
                *used = self.clock;
            }
        }

        let in_flight = self.pages.values().filter(|s| matches!(s, Slot::Loading)).count();
        let mut wanted: Vec<u64> = wanted_range.filter(|p| !self.pages.contains_key(p)).collect();
        // On-screen pages before the prefetch either side.
        wanted.sort_by_key(|p| if (first..=last).contains(p) { 0 } else { 1 });
        wanted.truncate(MAX_IN_FLIGHT.saturating_sub(in_flight));
        for page in &wanted {
            self.pages.insert(*page, Slot::Loading);
        }
        self.evict(first..=last);
        wanted
    }

    pub fn fill(&mut self, page: u64, result: Result<Vec<Row>, String>) {
        let slot = match result {
            Ok(rows) => Slot::Ready { rows, used: self.clock },
            Err(message) => Slot::Failed(message),
        };
        self.pages.insert(page, slot);
        self.evict(page..=page);
    }

    /// Drops the least recently used ready pages beyond the cap, never one
    /// in `keep` (the pages on screen).
    fn evict(&mut self, keep: std::ops::RangeInclusive<u64>) {
        let cap = ((MAX_ROWS / self.rows) as usize).max(2);
        let ready = self.pages.values().filter(|s| matches!(s, Slot::Ready { .. })).count();
        if ready <= cap {
            return;
        }
        let mut candidates: Vec<(u64, u64)> = self
            .pages
            .iter()
            .filter_map(|(page, slot)| match slot {
                Slot::Ready { used, .. } if !keep.contains(page) => Some((*used, *page)),
                _ => None,
            })
            .collect();
        candidates.sort();
        for (_, page) in candidates.into_iter().take(ready - cap) {
            self.pages.remove(&page);
        }
    }

    pub fn stats(&self) -> CacheStats {
        let mut stats = CacheStats::default();
        for slot in self.pages.values() {
            match slot {
                Slot::Ready { rows, .. } => {
                    stats.pages += 1;
                    stats.rows += rows.len();
                }
                Slot::Loading => stats.loading += 1,
                Slot::Failed(_) => {}
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_a_set_size_is_fetched_whole_and_alone() {
        let mut cache = PageCache::for_limit(RowLimit(Some(1_000)));
        // Page 3 on screen: that page, and neither of its neighbours.
        assert_eq!(cache.plan(3_000..3_020, 50_000), vec![3]);
        assert!(!cache.is_ready(3));
        cache.fill(3, Ok(rows(1_000)));
        assert!(cache.is_ready(3));
        assert!(matches!(cache.row(3_999), RowState::Ready(_)));
        assert!(matches!(cache.row(4_000), RowState::Loading));
        assert_eq!(cache.plan(3_000..3_020, 50_000), Vec::<u64>::new());
    }

    #[test]
    fn with_no_limit_small_pages_load_around_the_view() {
        let mut cache = PageCache::for_limit(RowLimit(None));
        assert_eq!(cache.page_rows(), PAGE_ROWS);
        assert_eq!(cache.plan(450..470, 50_000), vec![2, 1, 3]);
    }

    #[test]
    fn large_pages_keep_to_the_same_memory_though_two_stay() {
        let mut cache = PageCache::for_limit(RowLimit(Some(1_000)));
        for page in 0..12 {
            cache.fill(page, Ok(rows(1)));
        }
        assert_eq!(cache.stats().pages, 8, "8,000 rows' worth");

        let mut cache = PageCache::for_limit(RowLimit(Some(100_000)));
        for page in 0..5 {
            cache.fill(page, Ok(rows(1)));
        }
        assert_eq!(cache.stats().pages, 2);
    }

    #[test]
    fn a_cache_takes_over_the_rows_of_another() {
        let mut old = PageCache::for_limit(RowLimit(Some(100)));
        old.fill(0, Ok(rows(100)));
        old.mark_loading(1);
        let mut new = PageCache::for_limit(RowLimit(Some(100)));
        new.fill(2, Ok(rows(100)));
        new.absorb(old);
        assert!(new.is_ready(0) && new.is_ready(2));
        assert!(!new.is_ready(1), "a page still on its way belongs to the old fetch");
        assert_eq!(new.stats().loading, 0);
    }

    #[test]
    fn a_page_covers_its_share_of_the_table() {
        let mut showing = Showing::start(RowLimit(Some(1_000)));
        assert_eq!(showing.window(2_500), 0..1_000);
        assert_eq!(showing.pages(2_500), 3);
        showing.page = 2;
        assert_eq!(showing.window(2_500), 2_000..2_500);
        // A page past the end is empty, and a table with no rows has one page.
        showing.page = 9;
        assert_eq!(showing.window(2_500), 2_500..2_500);
        assert_eq!(showing.pages(0), 1);
        assert_eq!(showing.pages(1_000), 1);
        assert_eq!(showing.pages(1_001), 2);

        let all = Showing::start(RowLimit(None));
        assert_eq!(all.window(2_500), 0..2_500);
        assert_eq!(all.pages(2_500), 1);
    }

    #[test]
    fn a_fetch_corrects_an_estimated_total() {
        let showing = Showing::start(RowLimit(Some(1_000)));
        // The estimate was high: page 2 came back short.
        assert_eq!(showing.corrected_total(50_000, 2, 300, 1_000), 2_300);
        // Or empty, past the end.
        assert_eq!(showing.corrected_total(50_000, 7, 0, 1_000), 7_000);
        // It was low: a full last page means there's at least one more row.
        assert_eq!(showing.corrected_total(3_000, 2, 1_000, 1_000), 3_001);
        // A full page well inside it says nothing.
        assert_eq!(showing.corrected_total(50_000, 2, 1_000, 1_000), 50_000);
        // With No limit, the same, by the rows it fetches at a time.
        assert_eq!(Showing::start(RowLimit(None)).corrected_total(50_000, 2, 3, 200), 403);
    }

    fn rows(n: u64) -> Vec<Row> {
        (0..n).map(|i| vec![Some(i.to_string().into_boxed_str())].into_boxed_slice()).collect()
    }

    #[test]
    fn visible_pages_load_first_then_neighbours() {
        let mut cache = PageCache::default();
        // Rows 450..480 sit in page 2; neighbours are 1 and 3.
        assert_eq!(cache.plan(450..480, 10_000), vec![2, 1, 3]);
        // Nothing new while those are in flight.
        assert!(cache.plan(450..480, 10_000).is_empty());
        cache.fill(2, Ok(rows(PAGE_ROWS)));
        assert!(matches!(cache.row(455), RowState::Ready(r) if r[0].as_deref() == Some("55")));
        assert!(matches!(cache.row(250), RowState::Loading));
    }

    #[test]
    fn memory_stays_flat_while_scrolling_the_whole_table() {
        let total = 500_000;
        let mut cache = PageCache::default();
        let mut start = 0;
        while start < total {
            for page in cache.plan(start..start + 30, total) {
                let len = PAGE_ROWS.min(total - page * PAGE_ROWS);
                cache.fill(page, Ok(rows(len)));
            }
            assert!(cache.stats().pages <= MAX_PAGES);
            start += 97;
        }
        let stats = cache.stats();
        assert!(stats.rows <= MAX_PAGES * PAGE_ROWS as usize);
        // The pages at the end are the ones kept.
        assert!(matches!(cache.row(total - 1), RowState::Ready(_)));
        assert!(matches!(cache.row(0), RowState::Loading));
    }

    #[test]
    fn jumping_far_asks_for_the_new_spot_only() {
        let mut cache = PageCache::default();
        for page in cache.plan(0..30, 500_000) {
            cache.fill(page, Ok(rows(PAGE_ROWS)));
        }
        // Jump to the end: last page and its neighbour, not the gap between.
        assert_eq!(cache.plan(499_980..500_000, 500_000), vec![2499, 2498]);
    }

    #[test]
    fn failures_show_on_their_rows() {
        let mut cache = PageCache::default();
        cache.plan(0..10, 50);
        cache.fill(0, Err("permission denied for table orders".into()));
        assert!(matches!(cache.row(3), RowState::Failed(m) if m.contains("permission")));
    }
}
