//! What the page tells the live link about itself, for exclusive steps (design 2.7 and decision
//! 6): a hidden tab is not waited for in a step's drain (`visibilitychange`), and a page that is
//! closing ends any pause at once and sends what it kept (`pagehide`). Pure, so it is tested
//! natively; `web` (wasm32) registers the browser listeners and feeds this.

use std::cell::RefCell;
use std::rc::Rc;

/// One thing the page reports to the link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageReport {
    /// The page was hidden (`true`) or shown again (`false`).
    Hidden(bool),
    /// The page is closing for good: replay and flush now.
    Closing,
    /// The page is frozen for the back-forward cache (`pagehide` with `persisted`) and may come
    /// back: replay and flush now, and stand by. The step machine is not told it is closing,
    /// because craft-live cannot take that back.
    Frozen,
}

/// The link's side: `WordApp` in the browser, a recorder in the tests.
pub trait PageLink {
    fn page_hidden(&mut self, hidden: bool);
    fn page_closing(&mut self);
    fn page_frozen(&mut self);
}

impl PageLink for wordcraft_ui_egui::WordApp {
    fn page_hidden(&mut self, hidden: bool) {
        self.live_page_hidden(hidden);
    }
    fn page_closing(&mut self) {
        self.live_page_closing();
    }
    fn page_frozen(&mut self) {
        self.live_page_frozen();
    }
}

#[derive(Default)]
struct State {
    hidden: bool,
    closing: bool,
    queue: Vec<PageReport>,
}

/// The reports waiting for the link, shared by the browser listeners and the shell.
#[derive(Clone, Default)]
pub struct PageReports(Rc<RefCell<State>>);

impl PageReports {
    /// A page that starts hidden (`hidden`) or shown. The first report is of a change from it.
    pub fn new(hidden: bool) -> PageReports {
        PageReports(Rc::new(RefCell::new(State { hidden, closing: false, queue: Vec::new() })))
    }

    /// `visibilitychange` (or `pageshow`): the page is hidden or shown. Only a change is reported,
    /// and none while the page is closing.
    pub fn visibility(&self, hidden: bool) {
        let mut s = self.0.borrow_mut();
        if s.closing || s.hidden == hidden {
            return;
        }
        s.hidden = hidden;
        s.queue.push(PageReport::Hidden(hidden));
    }

    /// The page's visibility read once the listeners are in (`document.hidden()`): what it
    /// changed to while the runner started, before there was a listener, is reported. The same
    /// as [`visibility`](Self::visibility), named for where it is called.
    pub fn sync(&self, document_hidden: bool) {
        self.visibility(document_hidden);
    }

    /// `pagehide`; `persisted` when the browser keeps the page for the back-forward cache. A
    /// closing page is reported once and nothing after it; a persisted one goes on standby and
    /// is live again at [`restored`](Self::restored).
    pub fn closing(&self, persisted: bool) {
        let mut s = self.0.borrow_mut();
        if s.closing {
            return;
        }
        if persisted {
            s.hidden = true;
            s.queue.push(PageReport::Frozen);
        } else {
            s.closing = true;
            s.queue.push(PageReport::Closing);
        }
    }

    /// `pageshow` with `persisted`: the page came back from the cache, shown or not. Its step
    /// machine was never told it was closing (see [`PageReport::Frozen`]), so it pauses again.
    pub fn restored(&self, hidden: bool) {
        let mut s = self.0.borrow_mut();
        s.hidden = hidden;
        s.queue.push(PageReport::Hidden(hidden));
    }

    /// Say again that the page is hidden, when it is: a link that starts later (a tab opened in
    /// the background) was never told. Idempotent for the link.
    pub fn resend(&self) {
        let mut s = self.0.borrow_mut();
        if s.hidden && !s.closing {
            s.queue.push(PageReport::Hidden(true));
        }
    }

    /// Whether the page is hidden now, as last reported.
    #[cfg(test)]
    pub fn is_hidden(&self) -> bool {
        self.0.borrow().hidden
    }

    /// Give every waiting report to `link`, in the order they came; how many.
    pub fn deliver<L: PageLink + ?Sized>(&self, link: &mut L) -> usize {
        let queue = std::mem::take(&mut self.0.borrow_mut().queue);
        for report in &queue {
            match *report {
                PageReport::Hidden(hidden) => link.page_hidden(hidden),
                PageReport::Closing => link.page_closing(),
                PageReport::Frozen => link.page_frozen(),
            }
        }
        queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Link(Vec<PageReport>);

    impl PageLink for Link {
        fn page_hidden(&mut self, hidden: bool) {
            self.0.push(PageReport::Hidden(hidden));
        }
        fn page_closing(&mut self) {
            self.0.push(PageReport::Closing);
        }
        fn page_frozen(&mut self) {
            self.0.push(PageReport::Frozen);
        }
    }

    #[test]
    fn hiding_and_showing_the_page_is_reported_once_per_change() {
        let reports = PageReports::new(false);
        let mut link = Link::default();
        reports.visibility(false);
        assert_eq!(reports.deliver(&mut link), 0, "no change, no report");
        reports.visibility(true);
        reports.visibility(true);
        assert!(reports.is_hidden());
        reports.visibility(false);
        assert_eq!(reports.deliver(&mut link), 2);
        assert_eq!(link.0, [PageReport::Hidden(true), PageReport::Hidden(false)]);
        assert_eq!(reports.deliver(&mut link), 0, "each is given once");
    }

    #[test]
    fn a_page_that_starts_hidden_reports_when_shown() {
        let reports = PageReports::new(true);
        let mut link = Link::default();
        reports.visibility(true);
        reports.visibility(false);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(false)]);
    }

    #[test]
    fn a_closing_page_reports_once_and_hides_nothing_after() {
        let reports = PageReports::new(false);
        let mut link = Link::default();
        reports.visibility(true);
        reports.closing(false);
        reports.closing(false);
        reports.visibility(false);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(true), PageReport::Closing]);
    }

    #[test]
    fn a_page_kept_for_the_cache_is_frozen_not_closed_and_pauses_again_when_restored() {
        let reports = PageReports::new(false);
        let mut link = Link::default();
        reports.closing(true);
        reports.restored(false);
        reports.visibility(true);
        reports.deliver(&mut link);
        assert_eq!(
            link.0,
            [PageReport::Frozen, PageReport::Hidden(false), PageReport::Hidden(true)],
            "frozen once; the restore and the later hide are heard (a closing page would hear neither)"
        );
    }

    /// The page was shown when the store was made, hidden while the runner started: the sync
    /// after the listeners are in is what reports it (the old code had no such call), and later
    /// changes follow.
    #[test]
    fn a_page_hidden_during_start_up_is_reported_by_the_sync_and_then_followed() {
        let reports = PageReports::new(false);
        let mut link = Link::default();
        reports.sync(true);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(true)]);
        reports.visibility(false);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(true), PageReport::Hidden(false)]);
        let same = PageReports::new(true);
        same.sync(true);
        assert_eq!(same.deliver(&mut Link::default()), 0, "nothing changed, nothing reported");
    }

    #[test]
    fn a_link_that_starts_later_is_told_the_page_is_hidden() {
        let reports = PageReports::new(true);
        let mut link = Link::default();
        reports.resend();
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(true)]);
        let shown = PageReports::new(false);
        shown.resend();
        assert_eq!(shown.deliver(&mut Link::default()), 0, "nothing to say about a shown page");
    }
}
