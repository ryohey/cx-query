//! Forward pagination backed by an ordinary query entry.

use crate::ctx::Reads;
use crate::flight::FetchKind;
use crate::{Data, FetchCtx, Options, Query};
use std::fmt::Debug;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::Arc;

/// A list whose pages are accumulated behind one typed query key.
///
/// The value identifies the whole list. The page parameter can be an
/// opaque cursor, an offset, or a page number.
pub trait InfiniteQuery: Clone + Eq + Hash + Debug + Send + Sync + 'static {
    type Page: Send + Sync + 'static;
    type PageParam: Clone + Eq + Send + Sync + 'static;

    fn initial_page_param(&self) -> Self::PageParam;

    fn fetch_page(
        &self,
        ctx: &FetchCtx,
        param: &Self::PageParam,
    ) -> impl Future<Output = anyhow::Result<Self::Page>> + Send;

    /// Return the next parameter, or `None` at the end of the list.
    fn get_next_page_param(
        &self,
        last_page: &Self::Page,
        last_param: &Self::PageParam,
    ) -> Option<Self::PageParam>;

    fn options(&self) -> Options {
        Options::INHERIT
    }

    /// Retain at most this many pages, dropping the oldest on append.
    fn max_pages(&self) -> Option<NonZeroUsize> {
        None
    }
}

/// The ordinary query key for an infinite list. Use it with methods such
/// as `Client::fetch`, `Client::peek` and `Client::invalidate`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Infinite<Q>(pub Q);

/// Loaded pages and the parameters that fetched them.
pub struct InfiniteData<Page, Param> {
    pages: Vec<Arc<LoadedPage<Page, Param>>>,
    next: Option<Param>,
}

struct LoadedPage<Page, Param> {
    data: Page,
    param: Param,
    reads: Reads,
}

impl<Page, Param> InfiniteData<Page, Param> {
    pub fn pages(&self) -> impl ExactSizeIterator<Item = &Page> + DoubleEndedIterator {
        self.pages.iter().map(|page| &page.data)
    }

    pub fn page_params(&self) -> impl ExactSizeIterator<Item = &Param> + DoubleEndedIterator {
        self.pages.iter().map(|page| &page.param)
    }

    pub fn has_next_page(&self) -> bool {
        self.next.is_some()
    }
}

impl<Page, Param> Data<InfiniteData<Page, Param>> {
    pub fn is_fetching_next_page(&self) -> bool {
        self.fetching == Some(FetchKind::NextPage)
    }

    /// A failed append keeps the previously loaded pages available.
    pub fn next_page_error(&self) -> Option<&Arc<anyhow::Error>> {
        self.error
            .as_ref()
            .filter(|failure| failure.kind == FetchKind::NextPage)
            .map(|failure| &failure.error)
    }
}

impl<Q: InfiniteQuery> Query for Infinite<Q> {
    type Output = InfiniteData<Q::Page, Q::PageParam>;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<Self::Output> {
        let previous = ctx.inner.previous::<Self>(ctx.id);
        let (mut data, count) = match (ctx.flight.kind, previous) {
            (FetchKind::NextPage, Some(previous)) => (
                InfiniteData {
                    pages: previous.pages.clone(),
                    next: previous.next.clone(),
                },
                1,
            ),
            (_, previous) => {
                let first = previous
                    .as_ref()
                    .and_then(|data| data.pages.first())
                    .map_or_else(|| self.0.initial_page_param(), |page| page.param.clone());
                let count = previous.as_ref().map_or(1, |data| data.pages.len());
                (
                    InfiniteData {
                        pages: Vec::new(),
                        next: Some(first),
                    },
                    count,
                )
            }
        };
        for _ in 0..count {
            let Some(param) = data.next.take() else { break };
            let page_ctx = ctx.for_page();
            let page = self.0.fetch_page(&page_ctx, &param).await?;
            data.next = self.0.get_next_page_param(&page, &param);
            data.pages.push(Arc::new(LoadedPage {
                data: page,
                param,
                reads: page_ctx.into_reads(),
            }));
            // A cursor that points into the retained pages cannot advance the list.
            data.next = data
                .next
                .filter(|next| !data.pages.iter().any(|page| &page.param == next));
        }
        if let Some(max) = self.0.max_pages() {
            let excess = data.pages.len().saturating_sub(max.get());
            data.pages.drain(..excess);
        }
        let mut reads = ctx.reads();
        for page in &data.pages {
            reads.sources.extend(page.reads.sources.iter().cloned());
            reads.deps.extend(page.reads.deps.iter().copied());
        }
        Ok(data)
    }

    fn options(&self) -> Options {
        self.0.options()
    }

    fn weight(output: &Self::Output) -> u64 {
        output.pages.len() as u64
    }
}
