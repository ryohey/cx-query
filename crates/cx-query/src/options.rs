//! How fresh data stays and how long it is kept, at three levels: the
//! library's (TanStack Query's), the client's, the query's own.

use std::time::Duration;

/// How long fetched data counts as fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleTime {
    /// Stale this long after it was fetched or checked.
    After(Duration),
    /// Stale only when invalidated.
    Never,
}

/// How long an entry no view uses is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcTime {
    /// Dropped this long after no view asks for it.
    After(Duration),
    /// Kept while the client lives.
    Never,
}

/// How often entries in use are checked regardless of their stale time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Off,
    Every(Duration),
}

/// Attempts after a failure, `min(first × 2ⁿ, max)` apart.
///
/// ```
/// use cx_query::Retry;
/// use std::time::Duration;
///
/// let retry = Retry::times(5).backoff(Duration::from_millis(200), Duration::from_secs(10));
/// # let _ = retry;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    times: u32,
    first: Duration,
    max: Duration,
}

impl Retry {
    /// No retries: a failure is final.
    pub const NEVER: Retry = Retry::times(0).backoff(Duration::ZERO, Duration::ZERO);

    /// `times` attempts after a failure, 1 s apart at first and at most
    /// 30 s apart.
    pub const fn times(times: u32) -> Self {
        Self {
            times,
            first: Duration::from_secs(1),
            max: Duration::from_secs(30),
        }
    }

    /// The delay before the first retry, doubling up to `max`.
    pub const fn backoff(mut self, first: Duration, max: Duration) -> Self {
        self.first = first;
        self.max = max;
        self
    }

    pub(crate) fn attempts(&self) -> u32 {
        self.times
    }

    pub(crate) fn delay(&self, attempt: u32) -> Duration {
        self.first
            .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
            .min(self.max)
    }
}

/// TanStack Query's: three times, `min(1 s × 2ⁿ, 30 s)` apart.
impl Default for Retry {
    fn default() -> Self {
        Self::times(3)
    }
}

/// Options at one level, set with chained methods; what is left unset
/// takes the level below's: a query's, the client's, then the library's
/// (TanStack Query's defaults).
///
/// ```
/// use cx_query::{Options, Retry, StaleTime};
/// use std::time::Duration;
///
/// const SETTINGS: Options = Options::new()
///     .stale_time(StaleTime::After(Duration::from_secs(30)))
///     .retry(Retry::NEVER);
/// # let _ = SETTINGS;
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    stale_time: Option<StaleTime>,
    gc_time: Option<GcTime>,
    refetch_on_use: Option<bool>,
    refetch_on_focus: Option<bool>,
    refetch_interval: Option<Interval>,
    retry: Option<Retry>,
}

impl Options {
    /// Nothing set: every option takes the level below's.
    pub const fn new() -> Self {
        Self {
            stale_time: None,
            gc_time: None,
            refetch_on_use: None,
            refetch_on_focus: None,
            refetch_interval: None,
            retry: None,
        }
    }

    /// How long fetched data counts as fresh. Library default: zero.
    pub const fn stale_time(mut self, stale_time: StaleTime) -> Self {
        self.stale_time = Some(stale_time);
        self
    }

    /// How long an entry no view uses is kept. Library default: 5 minutes.
    pub const fn gc_time(mut self, gc_time: GcTime) -> Self {
        self.gc_time = Some(gc_time);
        self
    }

    /// Whether a stale entry is checked when a view starts asking for it.
    /// Library default: yes.
    pub const fn refetch_on_use(mut self, refetch: bool) -> Self {
        self.refetch_on_use = Some(refetch);
        self
    }

    /// Whether stale entries in use are checked when the app's window is
    /// focused. Library default: yes.
    pub const fn refetch_on_focus(mut self, refetch: bool) -> Self {
        self.refetch_on_focus = Some(refetch);
        self
    }

    /// How often entries in use are checked. Library default: off.
    pub const fn refetch_interval(mut self, interval: Interval) -> Self {
        self.refetch_interval = Some(interval);
        self
    }

    /// Attempts after a failure. Library default: [`Retry::default`].
    pub const fn retry(mut self, retry: Retry) -> Self {
        self.retry = Some(retry);
        self
    }

    /// TanStack Query's defaults.
    pub(crate) const LIBRARY: Options = Options::new()
        .stale_time(StaleTime::After(Duration::ZERO))
        .gc_time(GcTime::After(Duration::from_secs(5 * 60)))
        .refetch_on_use(true)
        .refetch_on_focus(true)
        .refetch_interval(Interval::Off)
        .retry(Retry::times(3));

    /// These options over `under`'s.
    pub(crate) fn over(self, under: Options) -> Options {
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
