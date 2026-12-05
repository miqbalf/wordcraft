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
    /// The page is closing: replay and flush now.
    Closing,
}

/// The link's side: `WordApp` in the browser, a recorder in the tests.
pub trait PageLink {
    fn page_hidden(&mut self, hidden: bool);
    fn page_closing(&mut self);
}

impl PageLink for wordcraft_ui_egui::WordApp {
    fn page_hidden(&mut self, hidden: bool) {
        self.live_page_hidden(hidden);
    }
    fn page_closing(&mut self) {
        self.live_page_closing();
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

    /// `pagehide`: the page is closing. Reported once.
    pub fn closing(&self) {
        let mut s = self.0.borrow_mut();
        if !s.closing {
            s.closing = true;
            s.queue.push(PageReport::Closing);
        }
    }

    /// `pageshow` after a `pagehide` the browser kept the page through (back-forward cache): the
    /// page is live again, shown or not.
    pub fn restored(&self, hidden: bool) {
        let mut s = self.0.borrow_mut();
        s.closing = false;
        s.hidden = hidden;
        s.queue.push(PageReport::Hidden(hidden));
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
        reports.closing();
        reports.closing();
        reports.visibility(false);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Hidden(true), PageReport::Closing]);
    }

    #[test]
    fn a_page_restored_from_the_cache_reports_its_visibility_again() {
        let reports = PageReports::new(false);
        let mut link = Link::default();
        reports.closing();
        reports.restored(false);
        reports.visibility(true);
        reports.deliver(&mut link);
        assert_eq!(link.0, [PageReport::Closing, PageReport::Hidden(false), PageReport::Hidden(true)]);
    }
}
