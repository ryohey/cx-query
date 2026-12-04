//! How fresh data stays and how long it is kept, at three levels: the
//! library's (TanStack Query's), the client's, the query's own.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleTime {
    /// Stale this long after it was fetched or checked.
    After(Duration),
    /// Stale only when invalidated.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcTime {
    /// Dropped this long after no view asks for it.
    After(Duration),
    /// Kept while the client lives.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Off,
    Every(Duration),
}

/// Attempts after a failure, `min(first × 2ⁿ, most)` apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    pub times: u32,
    pub first: Duration,
    pub most: Duration,
}

impl Retry {
    pub const NEVER: Retry = Retry {
        times: 0,
        first: Duration::ZERO,
        most: Duration::ZERO,
    };

    pub(crate) fn delay(&self, attempt: u32) -> Duration {
        self.first
            .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
            .min(self.most)
    }
}

/// Options at one level; a field left `None` takes the level below's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub stale_time: Option<StaleTime>,
    pub gc_time: Option<GcTime>,
    /// A stale entry is checked when a view starts asking for it.
    pub refetch_on_use: Option<bool>,
    /// Stale entries in use are checked when the app's window is focused.
    pub refetch_on_focus: Option<bool>,
    /// Entries in use are checked this often.
    pub refetch_interval: Option<Interval>,
    pub retry: Option<Retry>,
}

impl Options {
    pub const INHERIT: Options = Options {
        stale_time: None,
        gc_time: None,
        refetch_on_use: None,
        refetch_on_focus: None,
        refetch_interval: None,
        retry: None,
    };

    /// TanStack Query's defaults.
    pub const LIBRARY: Options = Options {
        stale_time: Some(StaleTime::After(Duration::ZERO)),
        gc_time: Some(GcTime::After(Duration::from_secs(5 * 60))),
        refetch_on_use: Some(true),
        refetch_on_focus: Some(true),
        refetch_interval: Some(Interval::Off),
        retry: Some(Retry {
            times: 3,
            first: Duration::from_secs(1),
            most: Duration::from_secs(30),
        }),
    };

    /// These options over `under`'s.
    pub fn over(self, under: Options) -> Options {
        Options {
            stale_time: self.stale_time.or(under.stale_time),
            gc_time: self.gc_time.or(under.gc_time),
            refetch_on_use: self.refetch_on_use.or(under.refetch_on_use),
            refetch_on_focus: self.refetch_on_focus.or(under.refetch_on_focus),
            refetch_interval: self.refetch_interval.or(under.refetch_interval),
            retry: self.retry.or(under.retry),
        }
    }

    pub(crate) fn resolve(self) -> Resolved {
        let all = self.over(Options::LIBRARY);
        let library = "the library's options are all set";
        Resolved {
            stale_time: all.stale_time.expect(library),
            gc_time: all.gc_time.expect(library),
            refetch_on_use: all.refetch_on_use.expect(library),
            refetch_on_focus: all.refetch_on_focus.expect(library),
            refetch_interval: all.refetch_interval.expect(library),
            retry: all.retry.expect(library),
        }
    }
}

/// Every option decided.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Resolved {
    pub stale_time: StaleTime,
    pub gc_time: GcTime,
    pub refetch_on_use: bool,
    pub refetch_on_focus: bool,
    pub refetch_interval: Interval,
    pub retry: Retry,
}
