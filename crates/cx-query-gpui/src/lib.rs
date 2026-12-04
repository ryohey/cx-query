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
use cx_query::{
    Client, Failure, Fetched, Id, Infinite, InfiniteData, InfiniteQuery, Observer, Query,
};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{App, Context, EntityId, Global, Task, Window};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub mod prelude {
    pub use crate::{QueryApp, QueryView};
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
    observers: HashMap<Id, Observer>,
    /// What the view asked for in the active render scope.
    asked: Option<HashSet<Id>>,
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
            client(cx).focus();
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
        query: Q,
    ) -> Fetched<InfiniteData<Q::Page, Q::PageParam>> {
        self.query(Infinite(query))
    }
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
        let id = client.id(&query);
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
}

/// Await a query as a GPUI task.
pub trait QueryApp {
    /// The output of `query` (fetched when stale), for listeners and async
    /// code.
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>>;

    /// Load the next page from a scroll or click handler.
    fn fetch_next_page<Q: InfiniteQuery>(
        &mut self,
        query: Q,
    ) -> Task<anyhow::Result<Arc<InfiniteData<Q::Page, Q::PageParam>>>>;
}

impl QueryApp for App {
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>> {
        let fetch = client(self).fetch(query);
        self.background_executor().spawn(fetch)
    }

    fn fetch_next_page<Q: InfiniteQuery>(
        &mut self,
        query: Q,
    ) -> Task<anyhow::Result<Arc<InfiniteData<Q::Page, Q::PageParam>>>> {
        let fetch = client(self).fetch_next_page(query);
        self.background_executor().spawn(fetch)
    }
}

#[cfg(test)]
mod tests;
