//! cx-query in gpui: a view names the data it shows in its render and
//! keeps no loading state.
//!
//! ```ignore
//! use cx_query_gpui::prelude::*;
//!
//! cx_query_gpui::init(cx, Client::builder().build());
//!
//! impl Render for UserCard {
//!     fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//!         cx.with_queries(|cx| match cx.query(User { id: self.id }) {
//!             Loading => div().child("Loading…"),
//!             Failed(e) => div().child(format!("Couldn't load: {e}")),
//!             Ready(user) => div().child(user.name.clone()),
//!         })
//!     }
//! }
//! ```
//!
//! A view uses the queries it asked for in its last `with_queries` scope: each is an
//! observer of its entry, notifying the view when what it shows changes.
//! A query the view no longer asks for is let go at its next render, and
//! all of them when the view is released.

pub use cx_query;
use cx_query::error::Failure;
use cx_query::{
    Client, Data, Fetched, Infinite, InfiniteData, InfiniteQuery, NextPage, Observer, Query,
    QueryId,
};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{App, Context, ElementId, EntityId, Global, Task, Window};
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub mod prelude {
    pub use crate::{QueryApp, QueryView, WithPrevious};
    pub use cx_query::prelude::*;
}

/// The client and the views' observers.
struct Queries {
    client: Client,
    views: HashMap<EntityId, Asks>,
    changed: UnboundedSender<EntityId>,
}

impl Global for Queries {}

/// One view's queries.
#[derive(Default)]
struct Asks {
    observers: HashMap<QueryId, Observer>,
    previous: HashMap<ElementId, Previous>,
    /// What the view asked for in the active render scope.
    asked: Option<HashSet<QueryId>>,
}

struct Previous {
    key: Box<dyn Any>,
    group: Box<dyn Any>,
    output: Arc<dyn Any + Send + Sync>,
    used: bool,
}

/// A query result with an opt-in placeholder for a page change.
pub enum WithPrevious<T> {
    Loading,
    Ready(Data<T>),
    /// Data from a different key in the same group, while this key loads.
    Placeholder(Arc<T>),
    Failed(Arc<anyhow::Error>),
}

/// Make `client` the one views ask.
pub fn init(cx: &mut App, client: Client) {
    let (changed, mut heard) = unbounded::<EntityId>();
    cx.set_global(Queries {
        client,
        views: HashMap::new(),
        changed,
    });
    cx.spawn(async move |cx| {
        while let Some(view) = heard.next().await {
            let mut views = vec![view];
            while let Ok(view) = heard.try_recv() {
                views.push(view);
            }
            cx.update(|cx| {
                for view in views {
                    cx.notify(view);
                }
            });
        }
    })
    .detach();
}

/// The client views ask.
pub fn client(cx: &App) -> Client {
    cx.global::<Queries>().client.clone()
}

/// Hear each failed fetch once, on the main thread (where a toast goes).
pub fn on_error(cx: &mut App, hook: impl Fn(&Failure, &mut App) + 'static) {
    let (sender, mut failures) = unbounded::<Failure>();
    client(cx).set_on_error(move |failure| {
        sender.unbounded_send(failure.clone()).ok();
    });
    cx.spawn(async move |cx| {
        while let Some(failure) = failures.next().await {
            cx.update(|cx| hook(&failure, cx));
        }
    })
    .detach();
}

/// Check the stale queries in use when `window` is focused.
pub fn refetch_on_focus<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    cx.observe_window_activation(window, |_, window, cx| {
        if window.is_window_active() {
            client(cx).notify_focus();
        }
    })
    .detach();
}

/// Queries in a view's render.
pub trait QueryView {
    /// Track the queries used by this render. Wrap the whole render body so
    /// branches that use zero queries release their previous observers too.
    fn with_queries<R>(&mut self, render: impl FnOnce(&mut Self) -> R) -> R;

    /// What this view shows of `query` now. The view uses the query until
    /// a `with_queries` render that omits it, and is notified when it changes.
    fn query<Q: Query>(&mut self, query: Q) -> Fetched<Q::Output>;

    /// Observe an infinite list inside this render's query scope.
    fn infinite_query<Q: InfiniteQuery>(
        &mut self,
        key: &Infinite<Q>,
    ) -> Fetched<InfiniteData<Q::Page, Q::PageParam>> {
        self.query(key.clone())
    }

    /// Keep a view's last successful result while a different key loads.
    /// Use a distinct slot per list and include filters or account identity
    /// in the group to keep placeholders within the same result set.
    fn query_with_previous<Q: Query, G: PartialEq + 'static>(
        &mut self,
        slot: impl Into<ElementId>,
        group: G,
        query: Q,
    ) -> WithPrevious<Q::Output>;
}

impl<V: 'static> QueryView for Context<'_, V> {
    fn with_queries<R>(&mut self, render: impl FnOnce(&mut Self) -> R) -> R {
        let view = self.entity_id();
        if !self.has_global::<Queries>() {
            return render(self);
        }
        let queries = self.global_mut::<Queries>();
        let first = !queries.views.contains_key(&view);
        let asks = queries.views.entry(view).or_default();
        if asks.asked.is_some() {
            return render(self);
        }
        asks.asked = Some(HashSet::new());
        if first {
            self.on_release(move |_, cx| {
                if cx.has_global::<Queries>() {
                    cx.global_mut::<Queries>().views.remove(&view);
                }
            })
            .detach();
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(self)));
        if self.has_global::<Queries>()
            && let Some(asks) = self.global_mut::<Queries>().views.get_mut(&view)
            && let Some(asked) = asks.asked.take()
        {
            asks.observers.retain(|id, _| asked.contains(id));
            asks.previous
                .retain(|_, value| std::mem::take(&mut value.used));
        }
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    fn query<Q: Query>(&mut self, query: Q) -> Fetched<Q::Output> {
        let view = self.entity_id();
        let Some(queries) = self.try_global::<Queries>() else {
            return Fetched::Failed(Arc::new(anyhow::anyhow!(
                "cx_query_gpui::init was not called"
            )));
        };
        if queries
            .views
            .get(&view)
            .and_then(|asks| asks.asked.as_ref())
            .is_none()
        {
            return Fetched::Failed(Arc::new(anyhow::anyhow!(
                "cx.query must run inside cx.with_queries"
            )));
        }
        let client = queries.client.clone();
        let changed = queries.changed.clone();
        let id = client.query_id(&query);
        let asks = self
            .global_mut::<Queries>()
            .views
            .get_mut(&view)
            .expect("a view has a scope");
        let id = if asks.observers.contains_key(&id) {
            id
        } else {
            let observer = client.observe(&query, move || {
                changed.unbounded_send(view).ok();
            });
            let id = observer.id();
            asks.observers.insert(id, observer);
            id
        };
        asks.asked
            .as_mut()
            .expect("the render scope is active")
            .insert(id);
        client.read(&query)
    }

    fn query_with_previous<Q: Query, G: PartialEq + 'static>(
        &mut self,
        slot: impl Into<ElementId>,
        group: G,
        query: Q,
    ) -> WithPrevious<Q::Output> {
        let fetched = self.query(query.clone());
        let view = self.entity_id();
        let slot = slot.into();
        let previous = if self.has_global::<Queries>()
            && let Some(asks) = self.global_mut::<Queries>().views.get_mut(&view)
            && asks.asked.is_some()
        {
            if let Fetched::Ready(data) = fetched {
                asks.previous.insert(
                    slot,
                    Previous {
                        key: Box::new(query),
                        group: Box::new(group),
                        output: data.output().clone(),
                        used: true,
                    },
                );
                return WithPrevious::Ready(data);
            }
            if let Some(previous) = asks.previous.get_mut(&slot) {
                if previous.group.downcast_ref::<G>() == Some(&group)
                    && let Some(previous_key) = previous.key.downcast_ref::<Q>()
                {
                    previous.used = true;
                    (previous_key != &query).then(|| {
                        previous
                            .output
                            .clone()
                            .downcast()
                            .expect("the slot holds this query's output")
                    })
                } else {
                    asks.previous.remove(&slot);
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        match fetched {
            Fetched::Loading => previous.map_or(WithPrevious::Loading, WithPrevious::Placeholder),
            Fetched::Ready(data) => WithPrevious::Ready(data),
            Fetched::Failed(error) => WithPrevious::Failed(error),
        }
    }
}

/// Await a query as a GPUI task.
pub trait QueryApp {
    /// The output of `query` (fetched when stale), for listeners and async
    /// code.
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>>;

    /// Load the next page from a scroll or click handler.
    fn fetch_next_page<Q: InfiniteQuery>(
        &mut self,
        key: &Infinite<Q>,
    ) -> Task<anyhow::Result<NextPage<InfiniteData<Q::Page, Q::PageParam>>>>;

    /// Start an automatic append only if the displayed snapshot is still ready.
    fn request_next_page<Q: InfiniteQuery>(
        &mut self,
        key: &Infinite<Q>,
        displayed: &InfiniteData<Q::Page, Q::PageParam>,
    ) -> bool;
}

impl QueryApp for App {
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>> {
        let fetch = client(self).fetch(query);
        self.background_executor().spawn(fetch)
    }

    fn fetch_next_page<Q: InfiniteQuery>(
        &mut self,
        key: &Infinite<Q>,
    ) -> Task<anyhow::Result<NextPage<InfiniteData<Q::Page, Q::PageParam>>>> {
        let fetch = client(self).fetch_next_page(key);
        self.background_executor().spawn(fetch)
    }

    fn request_next_page<Q: InfiniteQuery>(
        &mut self,
        key: &Infinite<Q>,
        displayed: &InfiniteData<Q::Page, Q::PageParam>,
    ) -> bool {
        client(self).request_next_page(key, displayed)
    }
}

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod tests;
