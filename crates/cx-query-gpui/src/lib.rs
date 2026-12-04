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
//!         match cx.query(User { id: self.id }) {
//!             Loading => div().child("Loading…"),
//!             Failed(e) => div().child(format!("Couldn't load: {e}")),
//!             Ready(user) => div().child(user.name.clone()),
//!         }
//!     }
//! }
//! ```
//!
//! A view uses the queries it asked for in its last render: each is an
//! observer of its entry, notifying the view when what it shows changes.
//! A query the view no longer asks for is let go at its next render, and
//! all of them when the view is released.

pub use cx_query;
use cx_query::{Client, Failure, Fetched, Id, Observer, Query};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{App, Context, EntityId, Global, Task, Window};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub mod prelude {
    pub use crate::{QueryApp, QueryView};
    pub use cx_query::prelude::*;
}

/// The client, the views' observers and the frame being drawn.
struct Queries {
    client: Client,
    views: HashMap<EntityId, Asks>,
    /// Counts frames in which a view asked; a frame closes when gpui runs
    /// its deferred work.
    frame: u64,
    frame_open: bool,
    changed: UnboundedSender<EntityId>,
}

impl Global for Queries {}

/// One view's queries.
#[derive(Default)]
struct Asks {
    frame: u64,
    observers: HashMap<Id, Observer>,
    /// What the view asked for in the frame `frame`.
    asked: HashSet<Id>,
}

/// Make `client` the one views ask.
pub fn init(cx: &mut App, client: Client) {
    let (changed, mut heard) = unbounded::<EntityId>();
    cx.set_global(Queries {
        client,
        views: HashMap::new(),
        frame: 0,
        frame_open: false,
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
    /// What this view shows of `query` now. The view uses the query until
    /// a render that does not ask for it, and is notified when it changes.
    fn query<Q: Query>(&mut self, query: Q) -> Fetched<Q::Output>;
}

impl<V: 'static> QueryView for Context<'_, V> {
    fn query<Q: Query>(&mut self, query: Q) -> Fetched<Q::Output> {
        let view = self.entity_id();
        let Some(queries) = self.try_global::<Queries>() else {
            return Fetched::Failed(Arc::new(anyhow::anyhow!(
                "cx_query_gpui::init was not called"
            )));
        };
        let client = queries.client.clone();
        let id = client.id(&query);
        let queries = self.global_mut::<Queries>();
        let opened = !queries.frame_open;
        if opened {
            queries.frame_open = true;
            queries.frame += 1;
        }
        let frame = queries.frame;
        let changed = queries.changed.clone();
        let first = !queries.views.contains_key(&view);
        let asks = queries.views.entry(view).or_default();
        let mut let_go = Vec::new();
        if asks.frame != frame {
            // A new render: let go what the last one did not ask for.
            let last = std::mem::take(&mut asks.asked);
            let gone: Vec<Id> = asks
                .observers
                .keys()
                .filter(|id| !last.contains(id))
                .copied()
                .collect();
            let_go.extend(gone.iter().filter_map(|id| asks.observers.remove(id)));
            asks.frame = frame;
        }
        asks.asked.insert(id);
        let observed = asks.observers.contains_key(&id);
        drop(let_go);
        if opened {
            self.defer(|cx| cx.global_mut::<Queries>().frame_open = false);
        }
        if first {
            self.on_release(move |_, cx| {
                if cx.has_global::<Queries>() {
                    let asks = cx.global_mut::<Queries>().views.remove(&view);
                    drop(asks);
                }
            })
            .detach();
        }
        if !observed {
            let observer = client.observe(&query, move || {
                changed.unbounded_send(view).ok();
            });
            if let Some(asks) = self.global_mut::<Queries>().views.get_mut(&view) {
                asks.observers.insert(id, observer);
            }
        }
        client.read(&query)
    }
}

/// The client's work from anywhere in the app.
pub trait QueryApp {
    /// The output of `query` (fetched when stale), for listeners and async
    /// code.
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>>;
    fn prefetch<Q: Query>(&mut self, query: Q);
    fn invalidate<Q: Query>(&mut self, query: &Q);
    fn invalidate_all<Q: Query>(&mut self);
    fn invalidate_where<Q: Query>(&mut self, matches: impl Fn(&Q) -> bool);
}

impl QueryApp for App {
    fn fetch<Q: Query>(&mut self, query: Q) -> Task<anyhow::Result<Arc<Q::Output>>> {
        let fetch = client(self).fetch(query);
        self.background_executor().spawn(fetch)
    }

    fn prefetch<Q: Query>(&mut self, query: Q) {
        client(self).prefetch(query);
    }

    fn invalidate<Q: Query>(&mut self, query: &Q) {
        client(self).invalidate(query);
    }

    fn invalidate_all<Q: Query>(&mut self) {
        client(self).invalidate_all::<Q>();
    }

    fn invalidate_where<Q: Query>(&mut self, matches: impl Fn(&Q) -> bool) {
        client(self).invalidate_where(matches);
    }
}

#[cfg(test)]
mod tests;
