//! Forward pagination backed by an ordinary query entry.

use crate::ctx::Reads;
use crate::error::ResetError;
use crate::flight::FetchKind;
use crate::{Data, FetchContext, Options, Query};
use std::fmt::{self, Debug};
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
        ctx: &FetchContext,
        param: &Self::PageParam,
    ) -> impl Future<Output = anyhow::Result<Self::Page>> + Send;

    /// Return the next parameter, or `None` at the end of the list.
    fn next_page_param(
        &self,
        last_page: &Self::Page,
        last_param: &Self::PageParam,
    ) -> Option<Self::PageParam>;

    fn options(&self) -> Options {
        Options::new()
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

/// What a request for the next page did.
#[derive(Debug)]
pub enum NextPage<T> {
    /// The list was empty, so the request loaded its first page.
    Loaded(Arc<T>),
    /// The request appended a page or joined the same append.
    Appended(Arc<T>),
    /// The request refreshed stale pages or joined an in-flight refresh.
    Refreshed(Arc<T>),
    /// The list had no next page.
    End(Arc<T>),
}

impl<T> NextPage<T> {
    pub fn data(&self) -> &Arc<T> {
        match self {
            Self::Loaded(data) | Self::Appended(data) | Self::Refreshed(data) | Self::End(data) => {
                data
            }
        }
    }
}

/// Loaded pages of `Q` and the parameters that fetched them.
pub struct InfiniteData<Q: InfiniteQuery> {
    pages: Vec<Arc<LoadedPage<Q::Page, Q::PageParam>>>,
    next: Option<Q::PageParam>,
}

struct LoadedPage<Page, Param> {
    data: Page,
    param: Param,
    reads: Reads,
}

struct Progress<Q: InfiniteQuery> {
    data: InfiniteData<Q>,
    remaining: usize,
}

impl<Q: InfiniteQuery> InfiniteData<Q> {
    pub fn pages(&self) -> impl ExactSizeIterator<Item = &Q::Page> + DoubleEndedIterator {
        self.pages.iter().map(|page| &page.data)
    }

    pub fn page_params(
        &self,
    ) -> impl ExactSizeIterator<Item = &Q::PageParam> + DoubleEndedIterator {
        self.pages.iter().map(|page| &page.param)
    }

    pub fn has_next_page(&self) -> bool {
        self.next.is_some()
    }
}

impl<Q: InfiniteQuery> Data<InfiniteData<Q>> {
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

impl<Q: InfiniteQuery> Debug for InfiniteData<Q>
where
    Q::Page: Debug,
    Q::PageParam: Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InfiniteData")
            .field("pages", &self.pages().collect::<Vec<_>>())
            .field("page_params", &self.page_params().collect::<Vec<_>>())
            .field("next", &self.next)
            .finish()
    }
}

impl<Q: InfiniteQuery> Query for Infinite<Q> {
    type Output = InfiniteData<Q>;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Self::Output> {
        let mut progress = ctx.flight.take_retry_state().unwrap_or_else(|| {
            let previous = ctx.inner.previous::<Self>(ctx.id, &ctx.flight);
            if ctx.flight.kind == FetchKind::NextPage
                && let Some(previous) = &previous
            {
                return Progress {
                    data: InfiniteData {
                        pages: previous.pages.clone(),
                        next: previous.next.clone(),
                    },
                    remaining: 1,
                };
            }
            let first = previous
                .as_ref()
                .and_then(|data| data.pages.first())
                .map_or_else(|| self.0.initial_page_param(), |page| page.param.clone());
            Progress {
                data: InfiniteData {
                    pages: Vec::new(),
                    next: Some(first),
                },
                remaining: previous.as_ref().map_or(1, |data| data.pages.len()),
            }
        });
        while progress.remaining > 0 {
            if ctx.flight.is_finished() {
                return Err(ResetError.into());
            }
            let data = &mut progress.data;
            let Some(param) = &data.next else { break };
            let page_ctx = ctx.for_page();
            let page = match self.0.fetch_page(&page_ctx, param).await {
                Ok(page) => page,
                Err(error) => {
                    ctx.flight.save_retry_state(progress);
                    return Err(error);
                }
            };
            let param = data.next.take().expect("a fetched page has a parameter");
            let next = self.0.next_page_param(&page, &param);
            data.pages.push(Arc::new(LoadedPage {
                data: page,
                param,
                reads: page_ctx.into_reads(),
            }));
            // A cursor that points into the retained pages cannot advance the list.
            data.next = next.filter(|next| !data.pages.iter().any(|page| &page.param == next));
            progress.remaining -= 1;
        }
        let mut data = progress.data;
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
